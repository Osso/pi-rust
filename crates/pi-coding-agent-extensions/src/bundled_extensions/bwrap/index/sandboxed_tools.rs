//! Registers the sandboxed read, write, edit, ls, find, grep and bash tools in place of the local tools.

use super::*;

fn register_sandboxed_tool(
    pi: &ExtensionApi,
    local_tool: ToolDefinition,
    runtime: &BwrapRuntime,
    create_local: Arc<dyn Fn(&JsString) -> ToolDefinition + Send + Sync>,
    create_sandboxed: CreateSandboxedTool,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let bwrap_command = runtime.bwrap_command.clone();
    let mut definition = local_tool;
    definition.execute = Arc::new(move |id, params, signal, on_update, ctx| {
        let create_local = Arc::clone(&create_local);
        let create_sandboxed = Arc::clone(&create_sandboxed);
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let cwd = ctx.cwd()?;
            let sandbox = read_sandbox_params(&ctx, &bwrap_command)?;
            let tool = match sandbox {
                Some(sandbox) => create_sandboxed(&cwd, &sandbox),
                None => create_local(&cwd),
            };
            (tool.execute)(id, params, signal, on_update, Some(ctx)).await
        })
    });
    pi.register_tool(definition)
}

fn create_sandboxed_read_tool_definition(
    extension_api: &ExtensionApi,
    cwd: &JsString,
    params: SandboxParams,
    tool_params: &Value,
) -> Result<ToolDefinition, HandlerError> {
    let external_skill = if let Some(path) = tool_params.get("path").and_then(Value::as_string) {
        let requested_path = resolve_to_cwd(path, cwd).map_err(|error| HandlerError::new(error.message().clone()))?;
        let commands = extension_api.get_commands()?;
        find_external_user_skill(&commands, &requested_path, cwd)?
    } else {
        None
    };
    Ok(create_read_tool_definition(
        cwd,
        ReadToolOptions {
            operations: Some(Arc::new(SandboxReadOperations { params, external_skill })),
            ..Default::default()
        },
    ))
}

fn register_sandboxed_read_tool(pi: &ExtensionApi, runtime: &BwrapRuntime) -> Result<(), HandlerError> {
    let mut read_tool = create_read_tool_definition(&runtime.local_cwd, ReadToolOptions::default());
    let extension_api = pi.clone();
    let bwrap_command = runtime.bwrap_command.clone();
    read_tool.execute = Arc::new(move |id, tool_params, signal, on_update, ctx| {
        let extension_api = extension_api.clone();
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let cwd = ctx.cwd()?;
            let sandbox = read_sandbox_params(&ctx, &bwrap_command)?;
            let tool = match sandbox {
                Some(params) => create_sandboxed_read_tool_definition(&extension_api, &cwd, params, &tool_params)?,
                None => create_read_tool_definition(&cwd, ReadToolOptions::default()),
            };
            (tool.execute)(id, tool_params, signal, on_update, Some(ctx)).await
        })
    });
    pi.register_tool(read_tool)
}

pub(super) fn register_standard_sandboxed_tools(
    pi: &ExtensionApi,
    runtime: &BwrapRuntime,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    register_sandboxed_read_tool(pi, runtime)?;
    let local_write = create_write_tool_definition(&runtime.local_cwd, WriteToolOptions::default());
    register_sandboxed_tool(
        pi,
        local_write,
        runtime,
        Arc::new(|cwd| create_write_tool_definition(cwd, WriteToolOptions::default())),
        Arc::new(|cwd, params| {
            create_write_tool_definition(
                cwd,
                WriteToolOptions {
                    operations: Some(Arc::new(SandboxWriteOperations { params: params.clone() })),
                },
            )
        }),
    )?;
    let local_edit = create_edit_tool_definition(&runtime.local_cwd, EditToolOptions::default());
    register_sandboxed_tool(
        pi,
        local_edit,
        runtime,
        Arc::new(|cwd| create_edit_tool_definition(cwd, EditToolOptions::default())),
        Arc::new(|cwd, params| {
            create_edit_tool_definition(
                cwd,
                EditToolOptions {
                    operations: Some(Arc::new(SandboxEditOperations {
                        read: SandboxReadOperations {
                            params: params.clone(),
                            external_skill: None,
                        },
                        write: SandboxWriteOperations { params: params.clone() },
                    })),
                },
            )
        }),
    )?;
    let local_ls = create_ls_tool_definition(&runtime.local_cwd, LsToolOptions::default());
    register_sandboxed_tool(
        pi,
        local_ls,
        runtime,
        Arc::new(|cwd| create_ls_tool_definition(cwd, LsToolOptions::default())),
        Arc::new(|cwd, params| {
            create_ls_tool_definition(
                cwd,
                LsToolOptions {
                    operations: Some(Arc::new(SandboxLsOperations { params: params.clone() })),
                },
            )
        }),
    )?;
    let local_find = create_find_tool_definition(&runtime.local_cwd, FindToolOptions::default());
    register_sandboxed_tool(
        pi,
        local_find,
        runtime,
        Arc::new(|cwd| create_find_tool_definition(cwd, FindToolOptions::default())),
        Arc::new(|cwd, params| {
            create_find_tool_definition(
                cwd,
                FindToolOptions {
                    operations: Some(Arc::new(SandboxFindOperations { params: params.clone() })),
                },
            )
        }),
    )
}

pub(super) fn register_sandboxed_bash_tool(
    pi: &ExtensionApi,
    runtime: &BwrapRuntime,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let mut local_bash = create_bash_tool_definition(&runtime.local_cwd, Default::default());
    let bwrap_command = runtime.bwrap_command.clone();
    local_bash.execute = Arc::new(move |id, params, signal, on_update, ctx| {
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let cwd = ctx.cwd()?;
            let sandbox = read_sandbox_params(&ctx, &bwrap_command)?;
            let tool = if let Some(sandbox) = sandbox {
                create_bash_tool_definition(
                    &cwd,
                    crate::core::tools::bash::BashToolOptions {
                        operations: Some(create_sandboxed_bash_operations(
                            sandbox.bwrap_command,
                            Some(sandbox.profile),
                            None,
                        )),
                        ..Default::default()
                    },
                )
            } else {
                let background_jobs = if ctx.multi_agent_store()?.is_some() {
                    Some(Arc::new(crate::core::tools::bash::BashBackgroundJobs {
                        get_lifecycle: None,
                        lifecycle: ctx.detached_job_lifecycle()?,
                    }))
                } else {
                    None
                };
                create_bash_tool_definition(
                    &cwd,
                    crate::core::tools::bash::BashToolOptions {
                        background_jobs,
                        detach_registry: ctx.tool_detach_registry()?,
                        ..Default::default()
                    },
                )
            };
            (tool.execute)(id, params, signal, on_update, Some(ctx)).await
        })
    });
    pi.register_tool(local_bash)
}

pub(super) fn register_sandboxed_grep_tool(
    pi: &ExtensionApi,
    runtime: &BwrapRuntime,
) -> Result<(), crate::core::extensions::types::HandlerError> {
    let mut local_grep = create_grep_tool_definition(&runtime.local_cwd, GrepToolOptions::default());
    let bwrap_command = runtime.bwrap_command.clone();
    local_grep.execute = Arc::new(move |_id, params, signal, on_update, ctx| {
        let bwrap_command = bwrap_command.clone();
        Box::pin(async move {
            let ctx = crate::core::extensions::types::require_extension_context(ctx)?;
            let cwd = ctx.cwd()?;
            let sandbox = read_sandbox_params(&ctx, &bwrap_command)?;
            if let Some(sandbox) = sandbox {
                execute_sandboxed_grep(&sandbox, &params, signal)
                    .await
                    .map_err(HandlerError::from)
            } else {
                let tool = create_grep_tool_definition(&cwd, GrepToolOptions::default());
                (tool.execute)("grep".into(), params, signal, on_update, Some(ctx)).await
            }
        })
    });
    pi.register_tool(local_grep)
}
