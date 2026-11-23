//! Retry transient provider failures during compaction and branch summarization.

use std::future::Future;
use std::time::Duration;

use pi_agent_core::agent::AgentError;
use pi_ai::types::AssistantMessage;
use pi_ai::utils::retry::{ProviderErrorKind, classify_provider_error};
use pi_js_compat::abort::AbortSignal;

/// Waits before each repeat; jitter adds up to one quarter of the base delay.
pub const SUMMARIZATION_RETRY_DELAYS_MS: [u64; 3] = [2_000, 4_000, 8_000];

fn jittered_delay(base_ms: u64) -> Result<Duration, AgentError> {
    let random = getrandom::u64().map_err(|error| AgentError::new(error.to_string()))? >> 11;
    let unit = random as f64 / 9_007_199_254_740_992.0;
    let delay_ms = base_ms as f64 * (1.0 + unit * 0.25);
    Ok(Duration::from_secs_f64(delay_ms / 1_000.0))
}

/// Repeat a request after transient failures. Rate limits and deterministic errors return at once.
pub async fn retry_transient_summarization<F, Fut>(
    mut request: F,
    signal: Option<&AbortSignal>,
) -> Result<AssistantMessage, AgentError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<AssistantMessage, AgentError>>,
{
    let mut response = request().await?;
    for base_delay_ms in SUMMARIZATION_RETRY_DELAYS_MS {
        if classify_provider_error(&response).kind != ProviderErrorKind::Transient
            || signal.is_some_and(AbortSignal::aborted)
        {
            return Ok(response);
        }
        let delay = jittered_delay(base_delay_ms)?;
        if let Some(signal) = signal {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                _ = signal.wait() => return Ok(response),
            }
        } else {
            tokio::time::sleep(delay).await;
        }
        if signal.is_some_and(AbortSignal::aborted) {
            return Ok(response);
        }
        response = request().await?;
    }
    Ok(response)
}
