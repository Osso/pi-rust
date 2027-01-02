//! Registers the sandboxed read, write, edit, ls, find, grep and bash tools in place of the local tools.

use super::*;
use crate::core::tools::bash::BashToolOptions;

/// Builds the tool one call runs: sandboxed when the session has a sandbox profile, local otherwise.
type SelectTool = Arc<
    dyn Fn(&ExtensionContext, &JsString, Option<SandboxParams>, &Value) -> Result<ToolDefinition, HandlerError>
        + Send
        + Sync,
>;

/// Registers `definition` so each call reads the session's sandbox profile and runs the selected tool.
fn register_sandbox_dispatch(
    pi: &ExtensionApi,
    mut definition: ToolDefinition,
    runtime: &BwrapRuntime,
    select: SelectTool,
) -> Result<(), HandlerError> {
    let bwrap_command = runtime.bwrap_command.clone();
    definition.execute = Arc::new(move |id, params, signal, on_update, ctx| {
        let select = Arc::clone(&select);
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let cwd = ctx.cwd()?;
            let sandbox = read_sandbox_params(&ctx, &bwrap_command)?;
            let tool = select(&ctx, &cwd, sandbox, &params)?;
            (tool.execute)(id, params, signal, on_update, Some(ctx)).await
        })
    });
    pi.register_tool(definition)
}

/// Registers a tool whose sandboxed form only swaps its file operations.
fn register_operation_tool(
    pi: &ExtensionApi,
    runtime: &BwrapRuntime,
    create: fn(&JsString, Option<&SandboxParams>) -> ToolDefinition,
) -> Result<(), HandlerError> {
    register_sandbox_dispatch(
        pi,
        create(&runtime.local_cwd, None),
        runtime,
        Arc::new(move |_ctx, cwd, sandbox, _params| Ok(create(cwd, sandbox.as_ref()))),
    )
}

fn create_sandboxed_read_tool_definition(
    extension_api: &ExtensionApi,
    ctx: &ExtensionContext,
    cwd: &JsString,
    params: SandboxParams,
    tool_params: &Value,
) -> Result<ToolDefinition, HandlerError> {
    let external_file = if let Some(path) = tool_params.get("path").and_then(Value::as_string) {
        let requested_path = resolve_to_cwd(path, cwd).map_err(|error| HandlerError::new(error.message().clone()))?;
        let commands = extension_api.get_commands()?;
        find_readable_external_file(
            &commands,
            &session_job_directories(ctx.multi_agent_store()?.as_deref())?,
            &requested_path,
            cwd,
        )?
    } else {
        None
    };
    Ok(create_read_tool_definition(
        cwd,
        ReadToolOptions {
            operations: Some(Arc::new(SandboxReadOperations { params, external_file })),
            ..Default::default()
        },
    ))
}

fn register_sandboxed_read_tool(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), HandlerError> {
    let extension_api = pi.clone();
    register_sandbox_dispatch(
        pi,
        create_read_tool_definition(&runtime.local_cwd, ReadToolOptions::default()),
        runtime,
        Arc::new(move |ctx, cwd, sandbox, tool_params| match sandbox {
            Some(params) => create_sandboxed_read_tool_definition(&extension_api, ctx, cwd, params, tool_params),
            None => Ok(create_read_tool_definition(cwd, ReadToolOptions::default())),
        }),
    )
}

fn create_write_tool(cwd: &JsString, sandbox: Option<&SandboxParams>) -> ToolDefinition {
    let operations = sandbox.map(|params| Arc::new(SandboxWriteOperations { params: params.clone() }) as _);
    create_write_tool_definition(cwd, WriteToolOptions { operations })
}

fn create_edit_tool(cwd: &JsString, sandbox: Option<&SandboxParams>) -> ToolDefinition {
    let operations = sandbox.map(|params| {
        Arc::new(SandboxEditOperations {
            read: SandboxReadOperations {
                params: params.clone(),
                external_file: None,
            },
            write: SandboxWriteOperations { params: params.clone() },
        }) as _
    });
    create_edit_tool_definition(cwd, EditToolOptions { operations })
}

pub(super) fn register_standard_sandboxed_tools(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), HandlerError> {
    register_sandboxed_read_tool(pi, runtime)?;
    register_operation_tool(pi, runtime, create_write_tool)?;
    register_operation_tool(pi, runtime, create_edit_tool)
}

/// Bash options that let a call move to a background job when the session has a multi-agent store.
fn background_bash_options(ctx: &ExtensionContext) -> Result<BashToolOptions, HandlerError> {
    let background_jobs = if ctx.multi_agent_store()?.is_some() {
        Some(Arc::new(crate::core::tools::bash::BashBackgroundJobs {
            get_lifecycle: None,
            lifecycle: ctx.detached_job_lifecycle()?,
        }))
    } else {
        None
    };
    Ok(BashToolOptions {
        background_jobs,
        detach_registry: ctx.tool_detach_registry()?,
        ..Default::default()
    })
}

fn create_local_bash_tool(ctx: &ExtensionContext, cwd: &JsString) -> Result<ToolDefinition, HandlerError> {
    let shell = read_shell_settings(ctx);
    Ok(create_bash_tool_definition(
        cwd,
        BashToolOptions {
            command_prefix: shell.command_prefix,
            shell_path: shell.shell_path,
            ..background_bash_options(ctx)?
        },
    ))
}

pub(super) fn register_sandboxed_bash_tool(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), HandlerError> {
    register_sandbox_dispatch(
        pi,
        create_bash_tool_definition(&runtime.local_cwd, Default::default()),
        runtime,
        Arc::new(|ctx, cwd, sandbox, _params| match sandbox {
            Some(sandbox) => Ok(create_bash_tool_definition(
                cwd,
                BashToolOptions {
                    operations: Some(create_sandboxed_bash_operations(
                        sandbox.bwrap_command,
                        Some(sandbox.profile),
                        None,
                    )),
                    ..background_bash_options(ctx)?
                },
            )),
            None => create_local_bash_tool(ctx, cwd),
        }),
    )
}

/// A read-only tool whose sandboxed form runs the local tool once inside the sandbox worker.
struct WorkerTool {
    operation: &'static str,
    /// Model parameters forwarded to the worker.
    parameters: &'static [&'static str],
    create_local: fn(&JsString) -> ToolDefinition,
}

const WORKER_TOOLS: [WorkerTool; 3] = [
    WorkerTool {
        operation: "grep",
        parameters: &["context", "glob", "ignoreCase", "limit", "literal", "path", "pattern"],
        create_local: |cwd| create_grep_tool_definition(cwd, GrepToolOptions::default()),
    },
    WorkerTool {
        operation: "ls",
        parameters: &["limit", "path"],
        create_local: |cwd| create_ls_tool_definition(cwd, LsToolOptions::default()),
    },
    WorkerTool {
        operation: "find",
        parameters: &["limit", "path", "pattern"],
        create_local: |cwd| create_find_tool_definition(cwd, FindToolOptions::default()),
    },
];

fn register_worker_tool(
    pi: &ExtensionApi,
    runtime: &BwrapRuntime,
    tool: &'static WorkerTool,
) -> Result<(), HandlerError> {
    let mut definition = (tool.create_local)(&runtime.local_cwd);
    let bwrap_command = runtime.bwrap_command.clone();
    definition.execute = Arc::new(move |id, params, signal, on_update, ctx| {
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let cwd = ctx.cwd()?;
            match read_sandbox_params(&ctx, &bwrap_command)? {
                Some(sandbox) => execute_sandboxed_tool(&sandbox, tool.operation, tool.parameters, &params, signal)
                    .await
                    .map_err(HandlerError::from),
                None => ((tool.create_local)(&cwd).execute)(id, params, signal, on_update, Some(ctx)).await,
            }
        })
    });
    pi.register_tool(definition)
}

/// Registers grep, ls and find, which run inside the sandbox worker under a sandbox profile.
pub(super) fn register_worker_tools(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), HandlerError> {
    WORKER_TOOLS
        .iter()
        .try_for_each(|tool| register_worker_tool(pi, runtime, tool))
}
