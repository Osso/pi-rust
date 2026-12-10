use super::*;

#[tokio::test(start_paused = true)]
async fn effort_uses_owner_thinking_level_when_command_targets_a_viewed_child() {
    let runtime = create_extension_runtime();
    let extension = load_effort(&runtime, "/repo").await;
    let mut options = HarnessOptions::new("/repo");
    options.model = Some(test_model(true));
    let harness = build_harness(extension.clone(), runtime, options).await;
    let concrete_target = Arc::new(ViewedThinkingTarget {
        model: test_model(true),
        level: std::sync::Mutex::new(ThinkingLevel::High),
        registry: support::model_registry().await,
    });
    let target: Arc<dyn pi_coding_agent::core::extensions::types::ViewedSessionMutationTarget> =
        concrete_target.clone();
    let resolver: pi_coding_agent::core::extensions::types::ViewedSessionMutationTargetResolver = {
        let target = Arc::clone(&target);
        Arc::new(move || Ok(Some(Arc::clone(&target))))
    };
    let viewed_context = pi_coding_agent::core::extensions::ExtensionCommandContext {
        context: harness
            .command_context()
            .context
            .with_viewed_session_mutation_target(resolver),
    };
    let multi_agent = extension
        .read()
        .commands
        .get(&JsString::from("multi-agent"))
        .expect("multi-agent command")
        .handler
        .clone();
    let effort = extension
        .read()
        .commands
        .get(&JsString::from("effort"))
        .expect("effort command")
        .handler
        .clone();

    multi_agent("disabled".into(), viewed_context.clone())
        .await
        .expect("disable main delegation");
    harness.actions.entries.lock().unwrap().clear();
    effort("ultra".into(), viewed_context.clone())
        .await
        .expect("set viewed child's effort");

    assert_eq!(target.thinking_level(), ThinkingLevel::Ultra);
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::Off);
    assert!(harness.actions.entries.lock().unwrap().is_empty());
    assert_eq!(
        harness.ui.last_notification(),
        Some((JsString::from("Effort: ultra"), Some(NotifyType::Info)))
    );

    *concrete_target.level.lock().unwrap() = ThinkingLevel::Ultra;
    *harness.thinking.lock().unwrap() = ThinkingLevel::High;
    multi_agent("disabled".into(), viewed_context)
        .await
        .expect("disable mode while viewing child");
    assert_eq!(target.thinking_level(), ThinkingLevel::Ultra);
    assert_eq!(*harness.thinking.lock().unwrap(), ThinkingLevel::High);
}
