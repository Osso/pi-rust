//! Abortable observers: abort settles the observer, not its producer.

use pi_agent_core::agent::{AgentToolResult, ToolError};
use pi_js_compat::abort::AbortSignal;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

type Completion = Arc<Mutex<Option<tokio::sync::oneshot::Sender<Result<AgentToolResult, ToolError>>>>>;

pub async fn observe_tool_producer<F>(producer: F, signal: Option<AbortSignal>) -> Result<AgentToolResult, ToolError>
where
    F: Future<Output = Result<AgentToolResult, ToolError>> + Send + 'static,
{
    let Some(signal) = signal else {
        return producer.await;
    };
    if signal.aborted() {
        return Err(ToolError::new("Operation aborted"));
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let completion = Arc::new(Mutex::new(Some(sender)));
    let abort_completion = completion.clone();
    let subscription = signal
        .subscribe(move |_| {
            settle(&abort_completion, Err(ToolError::new("Operation aborted")));
        })
        .map_err(|_| ToolError::new("Operation aborted"))?;
    tokio::spawn(async move {
        let result = producer.await;
        drop(subscription);
        settle(&completion, result);
    });
    receiver
        .await
        .map_err(|error| ToolError::new(format!("Tool operation failed to settle: {error}")))?
}

fn settle(completion: &Completion, result: Result<AgentToolResult, ToolError>) {
    if let Some(sender) = completion.lock().unwrap_or_else(PoisonError::into_inner).take() {
        // Later JS Promise settlements and delivery to a dropped observer are no-ops.
        let _ = sender.send(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::abort::AbortController;

    /// A producer that rejects settles the observer with its own error, not the abort reason;
    /// a later abort leaves that settlement unchanged.
    #[tokio::test]
    async fn a_rejecting_producer_settles_the_observer_once_with_its_own_error() {
        let controller = AbortController::new();
        let producer = async { Err(ToolError::new("EACCES: permission denied, open '/locked.txt'")) };
        let Err(error) = observe_tool_producer(producer, Some(controller.signal())).await else {
            panic!("the producer rejected");
        };
        assert_eq!(error.message, "EACCES: permission denied, open '/locked.txt'");
        controller.abort(None);
        assert!(controller.signal().aborted());
    }
}
