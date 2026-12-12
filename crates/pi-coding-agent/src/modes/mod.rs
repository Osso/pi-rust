//! Port of `packages/coding-agent/src/modes/index.ts`.

pub use pi_coding_agent_core::modes::extension_actions;
pub use pi_coding_agent_interactive::modes::interactive;
pub mod json_event;
pub mod print_mode;
pub mod rpc;
pub mod runtime_diagnostics;

pub use interactive::{
    InteractiveMode, InteractiveModeOptions, InteractiveTuiHandle, InteractiveTuiOptions, Renderer,
    create_interactive_tui,
};
pub use print_mode::{PrintMode, PrintModeOptions, run_print_mode};
pub use rpc::{
    CancelledResult, CycleModelResult, CycleThinkingLevelResult, EntriesResult, ExportHtmlResult, ForkMessage,
    ForkResult, ModelInfo, RpcClient, RpcClientError, RpcClientOptions, RpcCommand, RpcCommandBody, RpcEventListener,
    RpcExtensionUiRequest, RpcExtensionUiResponse, RpcResponse, RpcSessionState, TreeResult, run_rpc_mode,
};

#[cfg(unix)]
type ShutdownSignal = tokio::signal::unix::Signal;
#[cfg(windows)]
type ShutdownSignal = tokio::signal::windows::CtrlC;

#[cfg(windows)]
fn register_shutdown_handlers(
    mut spawn: impl FnMut(ShutdownSignal, &'static str) -> tokio::task::JoinHandle<()>,
) -> Result<Vec<tokio::task::JoinHandle<()>>, pi_ai::request::CallbackError> {
    Ok(vec![spawn(tokio::signal::windows::ctrl_c()?, "SIGINT")])
}

#[cfg(unix)]
fn register_shutdown_handlers(
    mut spawn: impl FnMut(ShutdownSignal, &'static str) -> tokio::task::JoinHandle<()>,
) -> Result<Vec<tokio::task::JoinHandle<()>>, pi_ai::request::CallbackError> {
    let mut tasks = Vec::new();
    for &signal in crate::utils::shell::shutdown_signals() {
        let kind = match signal {
            "SIGINT" => tokio::signal::unix::SignalKind::interrupt(),
            "SIGTERM" => tokio::signal::unix::SignalKind::terminate(),
            "SIGHUP" => tokio::signal::unix::SignalKind::hangup(),
            _ => {
                return Err(pi_ai::request::CallbackError::new(format!(
                    "Unsupported shutdown signal: {signal}"
                )));
            }
        };
        tasks.push(spawn(tokio::signal::unix::signal(kind)?, signal));
    }
    Ok(tasks)
}
