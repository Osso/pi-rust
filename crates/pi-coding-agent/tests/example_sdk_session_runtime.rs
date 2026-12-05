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
