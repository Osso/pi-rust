use super::*;
use std::sync::Mutex;

#[tokio::test]
async fn reload_preserves_flag_values_and_insertion_order_across_fresh_runtimes() {
    use pi_coding_agent::core::extensions::types::FlagValue;
    let fixture = fixture().await;
    let runner = fixture.session.extension_runner();
    runner.set_flag_value("z-enabled", FlagValue::Boolean(true));
    runner.set_flag_value("a-label", FlagValue::String("saved value".to_owned()));
    fixture.session.reload(None).await.unwrap();
    let values = fixture
        .session
        .extension_runner()
        .get_flag_values()
        .into_iter()
        .collect::<Vec<_>>();
    fixture.session.dispose();
    assert_eq!(
        values,
        vec![
            ("z-enabled".to_owned(), FlagValue::Boolean(true)),
            ("a-label".to_owned(), FlagValue::String("saved value".to_owned()))
        ]
    );
}

#[tokio::test]
async fn name_and_clear_extension_effects_start_before_the_setter_returns() {
    use pi_coding_agent::core::extensions::types::{ExtensionContext, SessionInfoChangedEvent};
    use pi_coding_agent::core::extensions::{ExtensionFactory, HandlerError};
    let names = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&names);
    let factory: ExtensionFactory = Arc::new(move |api| {
        let captured = Arc::clone(&captured);
        api.on_session_info_changed(move |event: SessionInfoChangedEvent, _ctx: ExtensionContext| {
            captured.lock().unwrap().push(event.name);
            Box::pin(async { Ok(None) }) as pi_ai::request::BoxFuture<'static, Result<Option<()>, HandlerError>>
        })
        .unwrap();
        Box::pin(async { Ok(()) })
    });
    let fixture = fixture_with_timeout_extension(factory).await;
    fixture.session.set_session_name(Some(&"named".into()), None).unwrap();
    let after_name = names.lock().unwrap().clone();
    fixture.session.clear_session_name().unwrap();
    let after_clear = names.lock().unwrap().clone();
    fixture.session.dispose();
    assert_eq!(after_name, vec![Some(JsString::from("named"))]);
    assert_eq!(after_clear, vec![Some(JsString::from("named")), None]);
}

#[tokio::test]
async fn required_request_auth_adds_login_guidance_for_a_bearer_provider_without_a_key() {
    use pi_coding_agent::core::model_registry::ProviderConfigInput;
    let fixture = fixture().await;
    let registry = fixture.session.model_registry();
    // Frozen registerProvider without models only overrides request config: bearer auth, no configured key.
    registry
        .register_provider(
            "openai",
            ProviderConfigInput {
                auth_header: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    let model = registry
        .get_all()
        .into_iter()
        .find(|model| model.provider == "openai")
        .expect("built-in openai model");
    fixture.session.agent().set_model(model.clone());
    let entry_id = fixture
        .session
        .session_manager()
        .append_compaction(
            &"checkpoint".into(),
            &"first".into(),
            10.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                provider_native: Some(pi_ai::types::ProviderNativeContext {
                    provider: model.provider.clone(),
                    api: model.api.clone(),
                    format: pi_ai::types::ProviderNativeFormat::OpenAIResponsesInput,
                    value: pi_js_compat::js_json::JsValue::from(json!([])),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let failure = fixture
        .session
        .materialize_compaction_summary(&entry_id)
        .await
        .unwrap_err();
    fixture.session.dispose();
    assert_eq!(
        failure.message(),
        &pi_coding_agent::core::auth_guidance::format_no_api_key_found_message("openai").unwrap()
    );
}

#[tokio::test]
async fn materialization_auth_failure_clears_busy_state_and_permits_retry() {
    let fixture = fixture().await;
    let mut model = fixture.session.model();
    model.provider = "unconfigured-provider".to_owned();
    fixture.session.agent().set_model(model);
    let entry_id = fixture
        .session
        .session_manager()
        .append_compaction(
            &"checkpoint".into(),
            &"first".into(),
            10.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                provider_native: Some(pi_ai::types::ProviderNativeContext {
                    provider: fixture.session.model().provider,
                    api: fixture.session.model().api,
                    format: pi_ai::types::ProviderNativeFormat::OpenAIResponsesInput,
                    value: pi_js_compat::js_json::JsValue::from(json!([])),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let first = fixture
        .session
        .materialize_compaction_summary(&entry_id)
        .await
        .unwrap_err();
    let busy = fixture.session.is_compacting();
    let second = fixture
        .session
        .materialize_compaction_summary(&entry_id)
        .await
        .unwrap_err();
    fixture.session.dispose();
    assert!(first.message().contains("No API key found"), "{:?}", first.message());
    assert!(!busy, "failed authentication must leave the controller's finally scope");
    assert_eq!(
        second.message(),
        first.message(),
        "retry must reach auth, not already-running rejection"
    );
}

#[tokio::test]
async fn materialize_compaction_summary_keeps_the_persisted_entry_unchanged() {
    let fixture = fixture().await;
    let model = fixture.session.model();
    let entry_id = fixture
        .session
        .session_manager()
        .append_compaction(
            &"stored checkpoint summary".into(),
            &"first".into(),
            10.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                provider_native: Some(pi_ai::types::ProviderNativeContext {
                    provider: model.provider,
                    api: model.api,
                    format: pi_ai::types::ProviderNativeFormat::OpenAIResponsesInput,
                    value: pi_js_compat::js_json::JsValue::from(json!([
                        {"type": "compaction_summary", "encrypted_content": "checkpoint"}
                    ])),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let before = fixture
        .session
        .session_manager()
        .get_entry(&entry_id)
        .cloned()
        .expect("stored compaction");
    fixture.faux.set_responses(vec![
        faux_assistant_message("Materialized plaintext summary", FauxAssistantMessageOptions::default()).into(),
    ]);

    let result = fixture
        .session
        .materialize_compaction_summary(&entry_id)
        .await
        .expect("materialization succeeds");

    assert_eq!(
        result,
        pi_coding_agent::core::compaction::MaterializeCompactionSummaryResult::Summary(
            "Materialized plaintext summary".into()
        )
    );
    assert_eq!(fixture.session.session_manager().get_entry(&entry_id), Some(&before));
    fixture.session.dispose();
}

#[tokio::test]
async fn materialize_compaction_summary_validates_the_entry_and_active_model() {
    let fixture = fixture().await;
    let missing = fixture
        .session
        .materialize_compaction_summary(&JsString::from("missing"))
        .await
        .unwrap_err();
    assert_eq!(missing.message(), "Entry missing not found");

    let message_id = fixture
        .session
        .session_manager()
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("kept".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    let non_compaction = fixture
        .session
        .materialize_compaction_summary(&message_id)
        .await
        .unwrap_err();
    assert_eq!(
        non_compaction.message(),
        &JsString::from(format!("Entry {} is not a compaction", encode_node_utf8(&message_id)))
    );

    let no_checkpoint = fixture
        .session
        .session_manager()
        .append_compaction(&"summary".into(), &message_id, 10.0, Default::default())
        .unwrap();
    let no_checkpoint_error = fixture
        .session
        .materialize_compaction_summary(&no_checkpoint)
        .await
        .unwrap_err();
    assert_eq!(
        no_checkpoint_error.message(),
        &JsString::from(format!(
            "Compaction entry {} has no provider-native checkpoint",
            encode_node_utf8(&no_checkpoint)
        ))
    );

    let model = fixture.session.model();
    let wrong_model = fixture
        .session
        .session_manager()
        .append_compaction(
            &"summary".into(),
            &message_id,
            10.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                provider_native: Some(pi_ai::types::ProviderNativeContext {
                    provider: "other-provider".to_owned(),
                    api: model.api.clone(),
                    format: pi_ai::types::ProviderNativeFormat::OpenAIResponsesInput,
                    value: pi_js_compat::js_json::JsValue::from(json!([])),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let mismatch = fixture
        .session
        .materialize_compaction_summary(&wrong_model)
        .await
        .unwrap_err();
    assert_eq!(
        mismatch.message(),
        &JsString::from(format!(
            "Compaction summary materialization requires an active other-provider/{} model",
            model.api
        ))
    );
    fixture.session.dispose();
}

#[tokio::test]
async fn abort_compaction_summary_materialization_aborts_the_provider_request() {
    let fixture = fixture().await;
    let model = fixture.session.model();
    let entry_id = fixture
        .session
        .session_manager()
        .append_compaction(
            &"checkpoint".into(),
            &"first".into(),
            10.0,
            pi_coding_agent::core::session_manager::CompactionAppendOptions {
                provider_native: Some(pi_ai::types::ProviderNativeContext {
                    provider: model.provider.clone(),
                    api: model.api.clone(),
                    format: pi_ai::types::ProviderNativeFormat::OpenAIResponsesInput,
                    value: pi_js_compat::js_json::JsValue::from(json!([])),
                }),
                ..Default::default()
            },
        )
        .unwrap();
    let request_started = Arc::new(tokio::sync::Notify::new());
    fixture
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new({
            let request_started = Arc::clone(&request_started);
            move |_context, options, _state, _model| {
                let signal = options
                    .and_then(|options| options.stream.request.signal)
                    .expect("materialization request signal");
                let request_aborted = Arc::new(tokio::sync::Notify::new());
                let request_aborted_listener = Arc::clone(&request_aborted);
                signal.add_listener(move |_| request_aborted_listener.notify_one());
                let request_started = Arc::clone(&request_started);
                Box::pin(async move {
                    request_started.notify_one();
                    request_aborted.notified().await;
                    Ok(faux_assistant_message(
                        "",
                        FauxAssistantMessageOptions {
                            stop_reason: Some(pi_ai::StopReason::Aborted),
                            ..Default::default()
                        },
                    ))
                })
            }
        }))]);

    let busy_entry_id = entry_id.clone();
    let session = fixture.session.clone();
    let materialization = tokio::spawn(async move { session.materialize_compaction_summary(&entry_id).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), request_started.notified())
        .await
        .expect("provider request started");
    assert!(fixture.session.is_compacting());
    let already_running = fixture
        .session
        .materialize_compaction_summary(&busy_entry_id)
        .await
        .unwrap_err();
    assert_eq!(
        already_running.message(),
        "Compaction summary materialization is already running"
    );

    fixture.session.abort_compaction_summary_materialization();
    let result = materialization
        .await
        .expect("materialization task")
        .expect("aborted result");
    assert_eq!(
        result,
        pi_coding_agent::core::compaction::MaterializeCompactionSummaryResult::Aborted
    );
    assert!(!fixture.session.is_compacting());
    fixture.session.dispose();
}
