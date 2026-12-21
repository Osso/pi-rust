//! Retry transient provider failures during compaction, not branch summarization.

use std::future::Future;
use std::time::Duration;

use pi_agent_core::agent::AgentError;
use pi_ai::types::AssistantMessage;
use pi_ai::utils::retry::{ProviderErrorKind, classify_provider_error};
use pi_js_compat::abort::AbortSignal;

/// Waits before each repeat; jitter adds up to one quarter of the base delay.
pub const SUMMARIZATION_RETRY_DELAYS_MS: [u64; 3] = [2_000, 4_000, 8_000];

const RANDOM_FRACTION_BITS: u32 = 53;
const RANDOM_FRACTION_SCALE: f64 = (1_u64 << RANDOM_FRACTION_BITS) as f64;
const MAX_JITTER_FRACTION: f64 = 0.25;

fn sample_jittered_delay(base_ms: u64) -> Result<Duration, AgentError> {
    let random_sample =
        getrandom::u64().map_err(|error| AgentError::new(error.to_string()))? >> (u64::BITS - RANDOM_FRACTION_BITS);
    let random_fraction = random_sample as f64 / RANDOM_FRACTION_SCALE;
    let delay_ms = base_ms as f64 * (1.0 + random_fraction * MAX_JITTER_FRACTION);
    Ok(Duration::from_secs_f64(delay_ms / 1_000.0))
}

fn retry_window_open(retry_until_ms: Option<f64>) -> bool {
    retry_until_ms.is_none_or(|expiry| pi_js_compat::date::js_now_millis() < expiry)
}

/// Repeat a request after transient failures. Rate limits and deterministic errors return at once.
pub async fn retry_transient_summarization<F, Fut>(
    mut request: F,
    signal: Option<&AbortSignal>,
    retry_until_ms: Option<f64>,
) -> Result<AssistantMessage, AgentError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<AssistantMessage, AgentError>>,
{
    let mut response = request().await?;
    for base_delay_ms in SUMMARIZATION_RETRY_DELAYS_MS {
        if classify_provider_error(&response).kind != ProviderErrorKind::Transient
            || signal.is_some_and(AbortSignal::aborted)
            || !retry_window_open(retry_until_ms)
        {
            return Ok(response);
        }
        let delay = sample_jittered_delay(base_delay_ms)?;
        let retry_after = match response.retry_after_ms {
            Some(retry_after_ms) if retry_after_ms.is_finite() && retry_after_ms > 0.0 => {
                Duration::try_from_secs_f64(retry_after_ms / 1_000.0)
                    .map_err(|error| AgentError::new(error.to_string()))?
            }
            _ => Duration::ZERO,
        };
        let delay = delay.max(retry_after);
        if let Some(expiry) = retry_until_ms {
            let remaining_ms = expiry - pi_js_compat::date::js_now_millis();
            if remaining_ms <= 0.0 || delay.as_secs_f64() * 1_000.0 >= remaining_ms {
                return Ok(response);
            }
        }
        if let Some(signal) = signal {
            tokio::select! {
                () = tokio::time::sleep(delay) => {}
                _ = signal.wait() => return Ok(response),
            }
        } else {
            tokio::time::sleep(delay).await;
        }
        if signal.is_some_and(AbortSignal::aborted) || !retry_window_open(retry_until_ms) {
            return Ok(response);
        }
        response = request().await?;
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::abort::AbortController;
    use pi_js_compat::js_json::JsString;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    const TRANSIENT_ERROR: &str = "ECONNRESET: The socket connection was closed unexpectedly. For more information, pass `verbose: true` in the second argument to fetch().";

    fn transient_error_response() -> AssistantMessage {
        let mut response = AssistantMessage::empty("anthropic-messages", "anthropic", "claude-sonnet-4-5", 0.0);
        response.stop_reason = pi_ai::types::StopReason::Error;
        response.error_message = Some(JsString::from(TRANSIENT_ERROR));
        response
    }

    #[tokio::test(start_paused = true)]
    async fn uses_each_base_delay_with_at_most_one_quarter_jitter() {
        let expected_delays_ms = [2_000, 4_000, 8_000];
        let request_times = Arc::new(Mutex::new(Vec::new()));
        let request_times_for_call = Arc::clone(&request_times);
        let request = move || {
            request_times_for_call
                .lock()
                .expect("request-time lock")
                .push(tokio::time::Instant::now());
            async { Ok(transient_error_response()) }
        };

        let last_response = retry_transient_summarization(request, None, None)
            .await
            .expect("transient responses return after the bounded retries");
        assert_eq!(
            last_response.error_message.as_ref(),
            Some(&JsString::from(TRANSIENT_ERROR))
        );

        let request_times = request_times.lock().expect("request-time lock");
        assert_eq!(request_times.len(), expected_delays_ms.len() + 1);
        for (request_pair, base_delay_ms) in request_times.windows(2).zip(expected_delays_ms) {
            let elapsed = request_pair[1].duration_since(request_pair[0]);
            let base_delay = Duration::from_millis(base_delay_ms);
            let maximum_delay = Duration::from_millis(base_delay_ms + base_delay_ms / 4);
            assert!(elapsed >= base_delay, "{elapsed:?} < {base_delay:?}");
            assert!(elapsed <= maximum_delay, "{elapsed:?} > {maximum_delay:?}");
        }
    }

    #[tokio::test]
    async fn skips_retries_when_signal_is_already_aborted() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let request_count_for_call = Arc::clone(&request_count);
        let request = move || {
            request_count_for_call.fetch_add(1, Ordering::SeqCst);
            async { Ok(transient_error_response()) }
        };
        let controller = AbortController::new();
        controller.abort(None);
        let signal = controller.signal();

        let response = retry_transient_summarization(request, Some(&signal), None)
            .await
            .expect("the previous response is returned when already aborted");
        assert_eq!(response.error_message.as_ref(), Some(&JsString::from(TRANSIENT_ERROR)));
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn propagates_request_errors_without_retrying() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let request_count_for_call = Arc::clone(&request_count);
        let request = move || {
            request_count_for_call.fetch_add(1, Ordering::SeqCst);
            async { Err::<AssistantMessage, AgentError>(AgentError::new("summary request rejected")) }
        };

        let error = retry_transient_summarization(request, None, None)
            .await
            .expect_err("request errors propagate");
        assert_eq!(error.message(), &JsString::from("summary request rejected"));
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_while_warm_and_skips_delays_that_end_after_expiry() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let request_count_for_call = Arc::clone(&request_count);
        let request = move || {
            request_count_for_call.fetch_add(1, Ordering::SeqCst);
            async { Ok(transient_error_response()) }
        };

        let warm = pi_js_compat::date::js_now_millis() + 60_000.0;
        let _ = retry_transient_summarization(request, None, Some(warm))
            .await
            .expect("warm retries return the last response");
        assert_eq!(request_count.load(Ordering::SeqCst), 4);

        request_count.store(0, Ordering::SeqCst);
        let mut retry_after = transient_error_response();
        retry_after.retry_after_ms = Some(15_000.0);
        let request_count_for_call = Arc::clone(&request_count);
        let request = move || {
            request_count_for_call.fetch_add(1, Ordering::SeqCst);
            let retry_after = retry_after.clone();
            async move { Ok(retry_after) }
        };
        let cold_after_delay = pi_js_compat::date::js_now_millis() + 10_000.0;
        let _ = retry_transient_summarization(request, None, Some(cold_after_delay))
            .await
            .expect("a retry that would become cold is not sent");
        assert_eq!(request_count.load(Ordering::SeqCst), 1);

        request_count.store(0, Ordering::SeqCst);
        let request_count_for_call = Arc::clone(&request_count);
        let request = move || {
            request_count_for_call.fetch_add(1, Ordering::SeqCst);
            async { Ok(transient_error_response()) }
        };
        let expired = pi_js_compat::date::js_now_millis() - 1.0;
        let _ = retry_transient_summarization(request, None, Some(expired))
            .await
            .expect("an expired policy returns the first response");
        assert_eq!(request_count.load(Ordering::SeqCst), 1);
    }
}
