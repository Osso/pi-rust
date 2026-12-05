#[path = "../examples/sdk/13_session_runtime.rs"]
pub mod example;
#[path = "support/sdk_output.rs"]
mod sdk_output;
#[path = "support/sdk_examples.rs"]
mod support;

#[tokio::test]
async fn queue_subscription_rebinds_without_duplicate_or_stale_output() {
    let (_home, mut options, requests) = support::fixture().await;
    options.session_manager = None;
    let output = std::sync::Arc::new(std::sync::Mutex::new(sdk_output::Output::default()));
    let starts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = std::sync::Arc::clone(&starts);
    let mut registry = pi_coding_agent::core::extensions::loader::ExtensionRegistry::new();
    registry.register(
        "fixture",
        std::sync::Arc::new(move |api| {
            let observed = std::sync::Arc::clone(&observed);
            let result = api.on_session_start(
                move |_: pi_coding_agent::core::extensions::types::SessionStartEvent,
                      _: pi_coding_agent::core::extensions::types::ExtensionContext| {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Box::pin(async { Ok(None) })
                        as pi_coding_agent::core::extensions::types::BoxFuture<
                            'static,
                            Result<Option<()>, pi_coding_agent::core::extensions::types::HandlerError>,
                        >
                },
            );
            Box::pin(async move { result.map_err(pi_coding_agent::core::extensions::types::HandlerError::new) })
        }),
    );
    let extensions = registry
        .load_extensions(&["fixture".into()], options.cwd.as_ref().unwrap(), None, None)
        .await
        .unwrap();
    assert!(extensions.errors.is_empty());
    options.resource_loader = Some(std::sync::Arc::new(
        pi_coding_agent::core::resource_loader::StaticResourceLoader {
            extensions: Some(extensions),
            ..Default::default()
        },
    ));
    let runtime = example::create_runtime(options).await.unwrap();
    let first = example::bind_session(&runtime, None, std::sync::Arc::clone(&output), false)
        .await
        .unwrap();
    assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    first.0.steer("first", Some(&[])).await.unwrap();
    let (_replacement_home, replacement_options, _) = support::fixture().await;
    let replacement = example::create_runtime(replacement_options).await.unwrap();
    let old = first.0.clone();
    let second = example::bind_session(&replacement, Some(first), std::sync::Arc::clone(&output), false)
        .await
        .unwrap();
    let live_events = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = std::sync::Arc::clone(&live_events);
    old.subscribe(std::sync::Arc::new(move |_| {
        observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }));
    let before = output.lock().unwrap().text();
    old.clear_queue();
    assert_eq!(
        live_events.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "outgoing session still emits events before disposal"
    );
    assert_eq!(output.lock().unwrap().text(), before);
    second.0.steer("second", Some(&[])).await.unwrap();
    second.0.follow_up("third", Some(&[])).await.unwrap();
    assert!(output.lock().unwrap().text().ends_with("Queued: 1\nQueued: 2\n"));
    second.0.unsubscribe(second.1);
    let before = output.lock().unwrap().text();
    second.0.clear_queue();
    assert_eq!(output.lock().unwrap().text(), before);
    replacement.dispose().await.expect("runtime disposal succeeds");
    runtime.dispose().await.expect("runtime disposal succeeds");
    assert!(requests.lock().unwrap().is_empty());
}

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;

#[tokio::test]
async fn sdk13_queue_output_failure_reports_stderr_and_continues() {
    if std::env::var_os("SDK13_CALLBACK_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sdk13_queue_output_failure_reports_stderr_and_continues",
                "--nocapture",
            ])
            .env("SDK13_CALLBACK_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(
            stderr
                .lines()
                .filter(|line| line.contains("Session event listener error (queue_update)"))
                .collect::<Vec<_>>(),
            ["Session event listener error (queue_update): Error: fixture queue writer refused"]
        );
        return;
    }
    let (_home, options, requests) = support::fixture().await;
    let runtime = example::create_runtime(options).await.unwrap();
    let output = std::sync::Arc::new(std::sync::Mutex::new(FailOnceWriter {
        failed: false,
        bytes: Vec::new(),
    }));
    let (session, id) = example::bind_session(&runtime, None, output.clone(), true)
        .await
        .unwrap();
    session.steer("first", Some(&[])).await.unwrap();
    session.follow_up("second", Some(&[])).await.unwrap();
    assert_eq!(output.lock().unwrap().bytes, b"Queued: \x1b[33m2\x1b[39m\n");
    session.unsubscribe(id);
    runtime.dispose().await.unwrap();
    assert!(requests.lock().unwrap().is_empty());
}

struct FailOnceWriter {
    failed: bool,
    bytes: Vec<u8>,
}
impl std::io::Write for FailOnceWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if !self.failed {
            self.failed = true;
            return Err(std::io::Error::other("fixture queue writer refused"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn sdk13_runtime_disposal_does_not_abort_queued_session_first() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let (_home, options, requests) = support::fixture().await;
    let runtime = example::create_runtime(options).await.unwrap();
    let (session, subscription) = example::bind_session(
        &runtime,
        None,
        Arc::new(std::sync::Mutex::new(sdk_output::Output::default())),
        false,
    )
    .await
    .unwrap();
    session.steer("pending fixture", Some(&[])).await.unwrap();
    assert!(session.has_pending_messages());
    session.unsubscribe(subscription);
    let queue_updates = Arc::new(AtomicUsize::new(0));
    let observed = queue_updates.clone();
    session.subscribe(Arc::new(move |event| {
        if matches!(
            event,
            pi_coding_agent::core::agent_session::AgentSessionEvent::QueueUpdate(_)
        ) {
            observed.fetch_add(1, Ordering::SeqCst);
        }
    }));
    let observed = session.clone();
    runtime.set_before_session_invalidate(Some(Arc::new(move || {
        assert!(
            observed.has_pending_messages(),
            "runtime must not abort before invalidation"
        );
        Ok(())
    })));
    runtime.dispose().await.unwrap();
    assert_eq!(
        queue_updates.load(Ordering::SeqCst),
        0,
        "abort would emit an empty QueueUpdate before disposal"
    );
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn sdk13_run_prints_colored_undefined_for_in_memory_session_files() {
    let (_home, options, requests) = support::fixture().await;
    let output = sdk_output::Output::default();
    let files = example::run(options, output.clone(), true).await.unwrap();
    assert_eq!(files, [None, None]);
    assert_eq!(
        output.text(),
        "Initial session: \x1b[90mundefined\x1b[39m\nAfter newSession(): \x1b[90mundefined\x1b[39m\n"
    );
    assert!(requests.lock().unwrap().is_empty());
}
