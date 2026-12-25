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
    ResumeTool, SendUserMessageOptions, ToolDefinition, ToolRenderContext, ToolRenderResultOptions, ToolRenderer,
    ToolResultRenderer, UserMessageContent, UserMessageDelivery, infallible_render_result,
};
use crate::core::permissions::presets::SandboxProfileName;
use crate::core::remote_host::{RemoteToolDetach, run_detachable_remote_tool};
use crate::core::session_manager::{SessionInfo, SessionManager};
use crate::core::tool_detach_registry::ToolDetachRegistry;
use crate::modes::interactive::theme::{Theme, ThemeColor, highlight_code};

use super::eval_tool::{PyrunEvalParams, PyrunPiRequestDispatcher, create_pyrun_eval_executor};
use super::runner::{PiRequest, PyrunRunnerClient, PyrunRunnerOptions, resolve_pyrun_runner_options};

mod executor;
mod mailbox_bridge;
mod pi_requests;
use executor::{ExecutorSlot, ForegroundCall, dispose_executor, evaluate_in_foreground, runner_config};
use mailbox_bridge::register_detached_pyrun_bridge;
use pi_requests::{
    agent_message_result, agent_message_tool, dispatch_builtin_pyrun_request, normalize_command_run_params,
    required_agent_bridge_tool,
};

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
    "Use Pyrun helpers directly: host, fs, cli, run, http, rg, fd, sqlite, kubectl, tools, text, seq, obj, and hr. json, Path, os, re, sys, time and collections are preloaded; do not import them.",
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

fn read_string_arg(args: &Value, key: &str) -> Option<JsString> {
    args.get(key).and_then(Value::as_string).cloned()
}

fn format_pyrun_result(
    text: &JsString,
    executed: Option<&JsString>,
    needs_error_prefix: bool,
    theme: &Theme,
) -> JsString {
    let output = executed.map_or_else(|| text.clone(), |executed| strip_saved_source(text, executed));
    let prefix = if needs_error_prefix && !output.starts_with("Error:") {
        "Error: "
    } else {
        ""
    };
    theme.fg(ThemeColor::ToolOutput, js_format!("{}{}", prefix, output))
}

/// Results saved before 2026-12-23 start with the source and an empty line.
fn strip_saved_source(text: &JsString, executed: &JsString) -> JsString {
    let source = executed.clone() + "\n";
    if executed.is_empty() || !(*text == source || text.starts_with(source.clone() + "\n")) {
        return text.clone();
    }
    let newlines = text.units()[executed.len()..]
        .iter()
        .take_while(|unit| **unit == u16::from(b'\n'))
        .count();
    text.slice(executed.len() + newlines, text.len())
}

fn get_executed_code(details: Option<&Value>) -> Option<JsString> {
    details?.get("executed").and_then(Value::as_string).cloned()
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
                if name == "grants" {
                    return Err(HandlerError::new(
                        "/grants requires an interactive selector; open it in Pi instead of Pyrun",
                    ));
                }
                return pi.call_command(name, Some(args)).await;
            }
            if let Some(result) =
                dispatch_builtin_pyrun_request(&request, &pi, &ctx, signal.clone(), active_tool_call_id.as_deref())
                    .await?
            {
                return Ok(Some(result));
            }
            dispatch_registered_pyrun_request(&pi, &handlers, request, ctx, signal, active_tool_call_id).await
        }) as BoxFuture<'static, Result<Option<Value>, HandlerError>>
    })
}

async fn dispatch_registered_pyrun_request(
    pi: &ExtensionApi,
    handlers: &[PyrunPiRequestHandler],
    request: PiRequest,
    ctx: ExtensionContext,
    signal: Option<pi_js_compat::abort::AbortSignal>,
    active_tool_call_id: Option<String>,
) -> Result<Option<Value>, HandlerError> {
    if let Some(required) = required_agent_bridge_tool(&request.method)
        && !pi.get_active_tools()?.iter().any(|tool| tool == required)
    {
        return Err(HandlerError::new(format!("Tool is not active: {required}")));
    }
    for handler in handlers {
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
}

fn pyrun_parameters() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "host": {"type":"string", "description":"pi server host ID; omit to run on this machine."},
            "cwd": {"type":"string", "description":"Working directory on the remote host; defaults to the current cwd."},
            "code": {"type": "string", "description": "Python source to evaluate."},
            "session_id": {"type": "string", "description": "Name of a Pyrun session whose Python process and ctx persist across calls in this Pi session; other globals start empty on each call, so keep values in ctx. Omit unless a later call reuses this ctx: it is not a label, and each name keeps a Python process for up to an hour. Secrets Broker tools (for example mysql-gc) reject calls from a named session: run them without session_id."}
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
        result.content.iter().filter_map(|item| match item {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    );
    let executed = get_executed_code(result.details.as_ref());
    // Only an error from outside the evaluation has no details; its text can lack the prefix.
    let needs_error_prefix = context.is_error && executed.is_none();
    let text = format_pyrun_result(&output, executed.as_ref(), needs_error_prefix, theme);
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
                let params = parse_pyrun_eval_params(&params);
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
        prompt_guidelines: Some(options.prompt_guidelines.unwrap_or_else(default_prompt_guidelines)),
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

fn parse_pyrun_eval_params(params: &Value) -> PyrunEvalParams {
    let string_param = |name: &str| params.get(name).and_then(Value::as_string).cloned();
    PyrunEvalParams {
        code: string_param("code").unwrap_or_default(),
        session_id: string_param("session_id"),
        host: string_param("host"),
        cwd: string_param("cwd"),
    }
}

fn default_prompt_guidelines() -> Vec<JsString> {
    PYRUN_PROMPT_GUIDELINES.iter().map(|line| (*line).into()).collect()
}

async fn evaluate_remote_pyrun(
    params: &PyrunEvalParams,
    ctx: &ExtensionContext,
    signal: Option<&pi_js_compat::abort::AbortSignal>,
    detach: Option<RemoteToolDetach>,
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
    let forwarded = Value::Object(forwarded);
    run_detachable_remote_tool(ctx, host.as_ref(), cwd, "pyrun_eval", forwarded, signal, detach).await
}

/// The configured detach registry, else the session's.
fn resolve_detach_registry(
    options: &PyrunExtensionOptions,
    ctx: &ExtensionContext,
) -> Result<Option<Arc<ToolDetachRegistry>>, HandlerError> {
    match options.detach_registry.clone() {
        Some(registry) => Ok(Some(registry)),
        None => ctx.tool_detach_registry(),
    }
}

/// The caller's detach handle for a host= evaluation of a model tool call.
fn remote_pyrun_detach(
    options: &PyrunExtensionOptions,
    call: &ForegroundCall,
) -> Result<Option<RemoteToolDetach>, HandlerError> {
    let (Some(_), Some(tool_call_id)) = (&call.params.host, &call.tool_call_id) else {
        return Ok(None);
    };
    Ok(
        resolve_detach_registry(options, &call.ctx)?.map(|registry| RemoteToolDetach {
            registry,
            tool_call_id: JsString::from(tool_call_id.as_str()),
        }),
    )
}

/// Who owns an evaluation: a persisted tool call with an execution identity (a model tool call or
/// an RPC `call_tool`) can detach to a durable background job; anything else runs in the foreground.
enum EvaluationOwner {
    Durable(DurableOwner),
    Foreground { session_path: Option<JsString> },
}

struct DurableOwner {
    store: Arc<crate::core::multi_agent_store::MultiAgentStore>,
    detach_registry: Arc<ToolDetachRegistry>,
    agent_id: JsString,
}

fn jobs_store(
    options: &PyrunExtensionOptions,
    ctx: &ExtensionContext,
) -> Result<Option<Arc<crate::core::multi_agent_store::MultiAgentStore>>, HandlerError> {
    match options.background_jobs_store.clone() {
        Some(store) => Ok(Some(store)),
        None => ctx.multi_agent_store(),
    }
}

fn evaluation_owner(options: &PyrunExtensionOptions, ctx: &ExtensionContext) -> Result<EvaluationOwner, HandlerError> {
    let store = jobs_store(options, ctx)?;
    let detach_registry = resolve_detach_registry(options, ctx)?;
    let persisted = store.and_then(|store| store.get_persistence_target().map(|target| (store, target)));
    let agent_id = ctx.tool_execution_agent_id.clone().map(JsString::from);
    Ok(match (persisted, detach_registry, agent_id) {
        (Some((store, _)), Some(detach_registry), Some(agent_id)) if cfg!(unix) => {
            EvaluationOwner::Durable(DurableOwner {
                store,
                detach_registry,
                agent_id,
            })
        }
        (persisted, _, _) => EvaluationOwner::Foreground {
            session_path: persisted.map(|(_, target)| target.session_path),
        },
    })
}

/// `pyrunExtension`.
pub fn install_pyrun_extension(pi: &ExtensionApi, options: PyrunExtensionOptions) -> Result<(), HandlerError> {
    if !is_pyrun_runner_available()? {
        return Ok(());
    }
    let dispatch_pi_request = create_pyrun_pi_dispatcher(pi, &options);
    register_detached_pyrun_bridge(pi, dispatch_pi_request.clone())?;
    let bwrap_command = resolve_bwrap_command(&options);
    let slot = Arc::new(ExecutorSlot::new());
    let slot_for_evaluate = Arc::clone(&slot);
    let resume = child_observer(Arc::clone(&dispatch_pi_request), options.clone());
    let dispatch_for_evaluate = dispatch_pi_request;
    let options_for_evaluate = options.clone();
    let bwrap_for_evaluate = bwrap_command.clone();
    let evaluate: PyrunEvaluate = Arc::new(move |params, ctx, on_update, signal, tool_call_id| {
        let slot = Arc::clone(&slot_for_evaluate);
        let dispatch = Arc::clone(&dispatch_for_evaluate);
        let options = options_for_evaluate.clone();
        let bwrap_command = bwrap_for_evaluate.clone();
        let call = ForegroundCall {
            params,
            ctx,
            on_update,
            signal,
            tool_call_id,
        };
        Box::pin(async move { evaluate_pyrun(&slot, dispatch, &options, &bwrap_command, call).await })
            as BoxFuture<'static, Result<AgentToolResult, HandlerError>>
    });
    pi.register_tool_with_resume(create_pyrun_tool_definition(evaluate, Default::default()), Some(resume))?;
    register_pyrun_shutdown(pi, &slot, &options, bwrap_command)?;
    Ok(())
}

fn is_pyrun_runner_available() -> Result<bool, HandlerError> {
    let command = super::runner::resolve_pyrun_runner_command(None);
    crate::utils::executable::is_executable_available(&command, &Default::default())
        .map_err(|error| HandlerError::new(error.message.clone()))
}

/// The configured bwrap command, then `PI_BWRAP_COMMAND`, then `bwrap`.
fn resolve_bwrap_command(options: &PyrunExtensionOptions) -> JsString {
    options
        .bwrap_command
        .clone()
        .or_else(|| pi_js_compat::process_env::get("PI_BWRAP_COMMAND").map(JsString::from))
        .unwrap_or_else(|| "bwrap".into())
}

fn child_observer(dispatch: PyrunPiRequestDispatcher, options: PyrunExtensionOptions) -> ResumeTool {
    Arc::new(
        move |(call, signal): (pi_ai::types::ToolCall, pi_js_compat::abort::AbortSignal), mut ctx: ExtensionContext| {
            let dispatch = Arc::clone(&dispatch);
            let options = options.clone();
            Box::pin(async move {
                let Some(execution) = call.execution else {
                    return Ok(None);
                };
                let params = parse_pyrun_eval_params(&Value::Object(call.arguments));
                if params.host.is_some() {
                    return Ok(None);
                }
                ctx.tool_execution_agent_id = Some(execution.agent_id);
                let call = ForegroundCall {
                    params,
                    ctx,
                    signal: Some(signal),
                    tool_call_id: Some(call.id),
                    on_update: None,
                };
                let EvaluationOwner::Durable(owner) = evaluation_owner(&options, &call.ctx)? else {
                    return Ok(None);
                };
                let config = runner_config(&call.ctx, &resolve_bwrap_command(&options)).await?;
                super::detached_evaluation::resume_child_evaluation(durable_input(owner, dispatch, config, call)).await
            }) as BoxFuture<'static, Result<Option<AgentToolResult>, HandlerError>>
        },
    )
}

/// Runs one evaluation on a remote host, in the foreground, or as a durable detachable job.
async fn evaluate_pyrun(
    slot: &ExecutorSlot,
    dispatch: PyrunPiRequestDispatcher,
    options: &PyrunExtensionOptions,
    bwrap_command: &JsString,
    call: ForegroundCall,
) -> Result<AgentToolResult, HandlerError> {
    let remote_detach = remote_pyrun_detach(options, &call)?;
    if let Some(remote) = evaluate_remote_pyrun(&call.params, &call.ctx, call.signal.as_ref(), remote_detach).await? {
        return Ok(remote);
    }
    let config = runner_config(&call.ctx, bwrap_command).await?;
    match evaluation_owner(options, &call.ctx)? {
        EvaluationOwner::Durable(owner) => {
            let input = durable_input(owner, dispatch, config, call);
            super::detached_evaluation::run_durable_detachable_pyrun_evaluation(input).await
        }
        EvaluationOwner::Foreground { session_path } => {
            evaluate_in_foreground(slot, config, session_path, &dispatch, call).await
        }
    }
}

fn durable_input(
    owner: DurableOwner,
    dispatch: PyrunPiRequestDispatcher,
    config: executor::RunnerConfig,
    call: ForegroundCall,
) -> super::detached_evaluation::DurablePyrunEvaluationInput {
    super::detached_evaluation::DurablePyrunEvaluationInput {
        agent_id: Some(owner.agent_id),
        ctx: call.ctx,
        detach_registry: owner.detach_registry,
        dispatch_pi_request: dispatch,
        on_update: call.on_update,
        params: call.params,
        pi_bridge_enabled: config.pi_bridge_enabled,
        tool_call_id: call.tool_call_id.map(JsString::from),
        runner_options: config.runner_options,
        signal: call.signal,
        store: owner.store,
    }
}

fn register_pyrun_shutdown(
    pi: &ExtensionApi,
    slot: &Arc<ExecutorSlot>,
    options: &PyrunExtensionOptions,
    bwrap_command: JsString,
) -> Result<(), HandlerError> {
    let slot_for_shutdown = Arc::clone(slot);
    let options = options.clone();
    pi.on_session_shutdown(
        move |event: crate::core::extensions::types::SessionShutdownEvent, ctx| {
            let slot = Arc::clone(&slot_for_shutdown);
            let options = options.clone();
            let bwrap_command = bwrap_command.clone();
            Box::pin(async move {
                let answered = if event.reason == crate::core::extensions::types::SessionShutdownReason::Restart {
                    super::detached_evaluation::answer_pending_restart_requests()
                } else {
                    Ok(())
                };
                dispose_executor(&slot);
                let released = match jobs_store(&options, &ctx) {
                    Ok(store) => executor::release_ended_sub_agent(store, &ctx, &bwrap_command).await,
                    Err(error) => Err(error),
                };
                for handler in options.pi_request_handlers {
                    if let Some(dispose) = handler.dispose {
                        dispose()?;
                    }
                }
                answered.and(released).map(|()| None)
            }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
        },
    )?;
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

#[cfg(test)]
mod lossless_tests {
    use super::pi_requests::normalize_resume_session_params;
    use super::*;
    #[test]
    fn result_renderer_strips_executed_units_without_repairing_remaining_output() {
        let theme_path = crate::fixture_package().join("theme/dark.json");
        let theme = crate::modes::interactive::theme::load_theme_from_path(
            &JsString::from(theme_path.to_str().expect("UTF-8 fixture path")),
            Some(crate::modes::interactive::theme::ColorMode::Truecolor),
        )
        .unwrap();
        let executed = JsString::from("code-") + JsString::from_utf16(vec![0xd800]);
        let output = JsString::from("output-") + JsString::from_utf16(vec![0xdfff]);
        let rendered = format_pyrun_result(&(executed.clone() + "\n\n" + &output), Some(&executed), false, &theme);
        assert_eq!(crate::utils::ansi::strip_ansi(&rendered), output);

        for (text, expected) in [("1", "1"), ("1\n", ""), ("1\n\n1", "1"), ("12\n", "12\n")] {
            let rendered = format_pyrun_result(&text.into(), Some(&"1".into()), false, &theme);
            assert_eq!(crate::utils::ansi::strip_ansi(&rendered), expected, "{text:?}");
        }
    }

    #[test]
    fn resume_name_remains_a_utf16_lookup_value() {
        let params = js_json::parse_lossless(r#"{"name":"session-\ud800"}"#).unwrap();
        let normalized = normalize_resume_session_params(Some(&params)).unwrap();
        assert_eq!(normalized.name, params["name"].as_string().cloned());
    }
}
