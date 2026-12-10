//! Rust port of the pinned `supervisor-session` bundled extension.

pub mod ask_command;
pub mod due_tasks;
pub mod inspect_session_tool;
pub mod interrupt_session_tool;
pub mod request_message;
pub mod server;

use std::sync::Arc;

use crate::core::extensions::types::{
    BeforeAgentStartEventResult, BoxFuture, ExtensionApi, HandlerError, RuntimeMailboxEventResult, ToolCallEventResult,
};

pub const SUPERVISOR_REQUEST_MESSAGE_TYPE: &str = "supervisor_request";
pub const SUPERVISOR_RESUME_MESSAGE_TYPE: &str = "supervisor_resume";
pub const REMINDER_MESSAGE_TYPE: &str = "reminder";

/// Registers the handlers and shared session-bound services for this extension.
pub fn supervisor_session_extension(
    pi: &ExtensionApi,
    due_task_options: due_tasks::DueTaskOptions,
) -> Result<(), HandlerError> {
    let server = server::SupervisorSessionServer::new(pi.clone())?;
    let due_tasks = due_tasks::DueTaskDelivery::new(pi.clone(), due_task_options);
    pi.register_message_renderer(
        SUPERVISOR_REQUEST_MESSAGE_TYPE,
        request_message::supervisor_request_message_renderer(),
    )
    .map_err(HandlerError::new)?;
    ask_command::register_ask_command(pi)?;
    register_tool_gate(pi, Arc::clone(&server))?;
    register_before_agent_start(pi)?;
    register_session_lifecycle(pi, &server, due_tasks)?;
    register_runtime_mailbox(pi)?;
    Ok(())
}

fn register_tool_gate(pi: &ExtensionApi, server: Arc<server::SupervisorSessionServer>) -> Result<(), HandlerError> {
    pi.register_tool_gate(Arc::new(
        move |event, context| -> BoxFuture<'static, Result<Option<ToolCallEventResult>, HandlerError>> {
            let result = server::is_supervisor_session(&context).map(|is_supervisor| {
                is_supervisor
                    .then(|| server::supervisor_tool_gate_result(&event, server.is_serving_request()))
                    .flatten()
            });
            Box::pin(async move { result })
        },
    ))
    .map_err(HandlerError::new)
}

fn register_before_agent_start(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.on_before_agent_start(
        |event, context| -> BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>> {
            let result = server::before_supervisor_agent_start(event, &context);
            Box::pin(async move { result })
        },
    )
    .map_err(HandlerError::new)
}

fn register_session_lifecycle(
    pi: &ExtensionApi,
    server: &Arc<server::SupervisorSessionServer>,
    due_tasks: Arc<due_tasks::DueTaskDelivery>,
) -> Result<(), HandlerError> {
    register_session_start(pi, server, &due_tasks)?;
    register_session_shutdown(pi, server, &due_tasks)?;
    register_agent_settled(pi, server, due_tasks)
}

fn register_session_start(
    pi: &ExtensionApi,
    server: &Arc<server::SupervisorSessionServer>,
    due_tasks: &Arc<due_tasks::DueTaskDelivery>,
) -> Result<(), HandlerError> {
    let start_server = Arc::clone(server);
    let start_due_tasks = Arc::clone(due_tasks);
    pi.on_session_start(
        move |_event, context| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let server = Arc::clone(&start_server);
            let due_tasks = Arc::clone(&start_due_tasks);
            Box::pin(async move {
                let tasks_url = if server::is_supervisor_session(&context)? {
                    server::supervisor_tasks_url(&context)?
                } else {
                    None
                };
                due_tasks.start(context.clone(), tasks_url);
                server.start(context).await?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

fn register_session_shutdown(
    pi: &ExtensionApi,
    server: &Arc<server::SupervisorSessionServer>,
    due_tasks: &Arc<due_tasks::DueTaskDelivery>,
) -> Result<(), HandlerError> {
    let shutdown_server = Arc::clone(server);
    let shutdown_due_tasks = Arc::clone(due_tasks);
    pi.on_session_shutdown(
        move |_event, _context| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let server = Arc::clone(&shutdown_server);
            let due_tasks = Arc::clone(&shutdown_due_tasks);
            Box::pin(async move {
                due_tasks.stop();
                server.stop()?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

fn register_agent_settled(
    pi: &ExtensionApi,
    server: &Arc<server::SupervisorSessionServer>,
    due_tasks: Arc<due_tasks::DueTaskDelivery>,
) -> Result<(), HandlerError> {
    let settled_server = Arc::clone(server);
    pi.on_agent_settled(
        move |_event, context| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let server = Arc::clone(&settled_server);
            let due_tasks = Arc::clone(&due_tasks);
            Box::pin(async move {
                server.on_agent_settled();
                due_tasks.settle(context).await;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

fn register_runtime_mailbox(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.on_runtime_mailbox(
        |event, context| -> BoxFuture<'static, Result<Option<RuntimeMailboxEventResult>, HandlerError>> {
            let result = server::handle_runtime_mailbox(&event, &context);
            Box::pin(async move { result.map(Some) })
        },
    )
    .map_err(HandlerError::new)
}
