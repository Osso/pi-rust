use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;

use pi_ai::utils::abort::{operation_signal, race_with_abort_signal};
use pi_ai::utils::abort_signals::combine_abort_signals;
use pi_js_compat::abort::AbortSignal;

#[tokio::test]
async fn races_an_operation_against_cancellation() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let cancelled_controller = signal_controller.clone();
    let task = tokio::spawn(async move {
        tokio::task::yield_now().await;
        cancelled_controller.abort(None);
    });

    let error = race_with_abort_signal(std::future::pending::<()>(), &signal)
        .await
        .expect_err("pending operation must abort");
    assert_eq!(error, signal.reason().unwrap());
    task.await.unwrap();
}

#[tokio::test]
async fn returns_the_operation_value_when_it_completes_first() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let value = race_with_abort_signal(async { 42 }, &signal).await.unwrap();
    assert_eq!(value, 42);
}

#[tokio::test]
async fn rejects_immediately_without_polling_when_already_cancelled() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    signal_controller.abort(None);
    let polls = Arc::new(AtomicUsize::new(0));
    let operation_polls = Arc::clone(&polls);
    let operation = std::future::poll_fn(move |_| {
        operation_polls.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(())
    });

    assert_eq!(
        race_with_abort_signal(operation, &signal).await,
        Err(signal.reason().unwrap())
    );
    assert_eq!(polls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn operation_signal_uses_the_given_token_or_a_fresh_one() {
    let fresh = operation_signal(None);
    assert!(!fresh.aborted());

    let provided_controller = pi_js_compat::abort::AbortController::new();
    let provided = provided_controller.signal();
    let shared = operation_signal(Some(&provided));
    provided_controller.abort(None);
    assert!(shared.aborted());
}

#[tokio::test]
async fn combines_no_signals_without_a_token() {
    let combined = combine_abort_signals(&[]);
    assert!(combined.signal().is_none());
    combined.cleanup();
}

#[tokio::test]
async fn combines_one_signal_without_a_bridge_task() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let combined = combine_abort_signals(&[Some(signal.clone())]);

    assert!(combined.signal().is_some());
    signal_controller.abort(None);
    assert!(combined.signal().unwrap().aborted());
    combined.cleanup();
}

#[tokio::test]
async fn combines_multiple_signals_into_a_child_token() {
    let first_controller = pi_js_compat::abort::AbortController::new();
    let first = first_controller.signal();
    let second_controller = pi_js_compat::abort::AbortController::new();
    let second = second_controller.signal();
    let combined = combine_abort_signals(&[Some(first.clone()), None, Some(second.clone())]);
    let token = combined.signal().unwrap().clone();
    assert!(!token.aborted());

    first_controller.abort(None);
    tokio::task::yield_now().await;
    assert!(token.aborted());
    combined.cleanup();
}

#[tokio::test]
async fn stops_propagating_after_cleanup() {
    let first_controller = pi_js_compat::abort::AbortController::new();
    let first = first_controller.signal();
    let second_controller = pi_js_compat::abort::AbortController::new();
    let second = second_controller.signal();
    let combined = combine_abort_signals(&[Some(first.clone()), Some(second.clone())]);
    let token = combined.signal().unwrap().clone();

    combined.cleanup();
    second_controller.abort(None);
    tokio::task::yield_now().await;
    assert!(!token.aborted());
}

#[tokio::test]
async fn aborts_immediately_when_a_source_signal_is_already_cancelled() {
    let cancelled_controller = pi_js_compat::abort::AbortController::new();
    let cancelled = cancelled_controller.signal();
    cancelled_controller.abort(None);
    let combined = combine_abort_signals(&[Some(cancelled), Some(AbortSignal::default())]);

    assert!(combined.signal().unwrap().aborted());
    combined.cleanup();
}

#[test]
fn combine_preserves_single_identity_and_first_preaborted_reason() {
    use pi_js_compat::abort::{AbortController, AbortReason};
    use pi_js_compat::js_json::JsValue;
    assert!(combine_abort_signals(&[None, None]).signal().is_none());
    let first = AbortController::new();
    let second = AbortController::new();
    let single = combine_abort_signals(&[None, Some(first.signal()), None]);
    assert_eq!(single.signal(), Some(&first.signal()));
    single.cleanup();
    let reason = AbortReason::Value(JsValue::Bool(false));
    first.abort(Some(reason.clone()));
    second.abort(Some(AbortReason::Value(JsValue::Null)));
    assert_eq!(single.signal().unwrap().reason(), Some(reason.clone()));
    let combined = combine_abort_signals(&[Some(first.signal()), Some(second.signal())]);
    assert_eq!(combined.signal().unwrap().reason(), Some(reason));
}

#[test]
fn combine_retained_signal_forwards_first_reason_inline_without_runtime() {
    use pi_js_compat::abort::{AbortController, AbortReason};
    use pi_js_compat::js_json::{JsString, JsValue};
    let first = AbortController::new();
    let second = AbortController::new();
    let signal = combine_abort_signals(&[Some(first.signal()), Some(second.signal())])
        .signal()
        .unwrap()
        .clone();
    assert_eq!(signal.reason(), None);
    let reason = AbortReason::Value(JsValue::String(JsString::from_utf16(vec![0xd800, 0x61])));
    second.abort(Some(reason.clone()));
    assert_eq!(signal.reason(), Some(reason.clone()));
    first.abort(Some(AbortReason::Value(JsValue::Null)));
    assert_eq!(signal.reason(), Some(reason));
}
