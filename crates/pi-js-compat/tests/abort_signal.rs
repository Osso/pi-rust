use pi_js_compat::abort::{AbortController, AbortReason, AbortSignal};
use pi_js_compat::js_json as json;
use std::sync::Arc;

#[test]
fn signal_equality_compares_shared_signal_not_current_reason() {
    let signal = AbortSignal::default();
    assert_eq!(signal, signal.clone());
    assert_ne!(signal, AbortSignal::default());
    assert_ne!(AbortSignal::abort(None), AbortSignal::abort(None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn awaiting_abort_cannot_lose_a_notification_and_composites_keep_sources_alive() {
    for iteration in 0..100 {
        let controller = AbortController::new();
        let signal = controller.signal();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let ready = barrier.clone();
        let waiter = tokio::spawn(async move {
            ready.wait().await;
            signal.wait().await
        });
        barrier.wait().await;
        if iteration % 2 == 0 {
            tokio::task::yield_now().await;
        }
        let expected = AbortReason::Value(json!({"iteration":iteration}));
        controller.abort(Some(expected.clone()));
        assert_eq!(waiter.await.unwrap(), expected);
    }
    let signal = AbortSignal::any(&[AbortSignal::timeout(1.0).unwrap()]);
    let reason = tokio::time::timeout(std::time::Duration::from_secs(1), signal.wait())
        .await
        .unwrap();
    assert!(matches!(reason,AbortReason::DomException(error) if error.name=="TimeoutError"));
}

#[tokio::test]
async fn dropping_the_last_timeout_owner_releases_its_runtime_task() {
    let runtime = tokio::runtime::Handle::current();
    let baseline = runtime.metrics().num_alive_tasks();
    let signal = AbortSignal::timeout(60_000.0).unwrap();
    tokio::task::yield_now().await;
    assert!(runtime.metrics().num_alive_tasks() > baseline);
    drop(signal);
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while runtime.metrics().num_alive_tasks() > baseline {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("unowned timeout must not retain an active runtime task");
}
