use super::*;

#[tokio::test]
async fn configured_pool_uses_restrictive_metadata_and_member_auth() {
    let dir = temp_dir("pool-metadata");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {},
            "pools": {"flash": ["anthropic/claude-opus-4-8", "openai/gpt-5.5"]}
        })
        .to_string(),
    )
    .unwrap();
    let registry = registry(
        storage_with(&[("anthropic", json!({"type": "api_key", "key": "anthropic-key"}))]),
        Some(path.display().to_string()),
    )
    .await;

    let pool = registry.find("pool", "flash").expect("configured pool model");
    let wire = serde_json::to_value(&pool).unwrap();
    let keys: Vec<&str> = wire.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "provider",
            "id",
            "name",
            "api",
            "baseUrl",
            "contextWindow",
            "maxTokens",
            "input",
            "reasoning",
            "thinkingLevelMap",
            "cost"
        ]
    );
    assert_eq!(pool.name, "Pool flash");
    assert_eq!(pool.provider, "pool");
    assert_eq!(pool.api, "pool");
    let members = [
        registry.find("anthropic", "claude-opus-4-8").unwrap(),
        registry.find("openai", "gpt-5.5").unwrap(),
    ];
    assert_eq!(
        pool.context_window,
        members
            .iter()
            .map(|member| member.context_window)
            .fold(f64::INFINITY, f64::min)
    );
    assert_eq!(
        pool.max_tokens,
        members
            .iter()
            .map(|member| member.max_tokens)
            .fold(f64::INFINITY, f64::min)
    );
    let common_input = members[0]
        .input
        .iter()
        .copied()
        .filter(|modality| members.iter().all(|member| member.input.contains(modality)))
        .collect::<Vec<_>>();
    assert_eq!(pool.input, common_input);
    assert_eq!(pool.reasoning, members.iter().all(|member| member.reasoning));
    assert_eq!(pool.cost.rates, members[0].cost.rates);
    assert_eq!(pool.cost.properties, members[0].cost.properties);
    let member_levels = members
        .iter()
        .map(pi_ai::models::get_supported_thinking_levels)
        .collect::<Vec<_>>();
    let common_levels = member_levels[0]
        .iter()
        .copied()
        .filter(|level| member_levels.iter().all(|supported| supported.contains(level)))
        .collect::<Vec<_>>();
    assert_eq!(pi_ai::models::get_supported_thinking_levels(&pool), common_levels);
    assert!(registry.has_configured_auth(&pool).unwrap());
    assert!(registry.get_available().unwrap().contains(&pool));
    let member_message = AssistantMessage::empty("anthropic", "anthropic", "claude-opus-4-8", 1.0);
    assert!(registry.is_message_from_model(&member_message, &pool));
    assert!(!registry.is_message_from_model(&member_message, &registry.find("openai", "gpt-5.5").unwrap()));
    assert!(matches!(
        registry.get_api_key_and_headers(&pool).await.unwrap(),
        ResolvedRequestAuth::Ok { api_key: Some(key), .. } if key == "pool"
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pool_stream_cases_run_in_isolated_processes() {
    for test_name in [
        "pool_rotation_probes::pool_stream_rotates_on_quota_and_rate_limit_then_skips_cooling_members",
        "pool_rotation_probes::pool_stream_keeps_in_flight_members_across_same_name_refresh",
        "pool_rotation_probes::pool_stream_returns_the_earliest_retry_after_when_all_members_are_rate_limited",
        "pool_rotation_probes::pool_stream_preserves_zero_retry_after_when_a_rate_limit_expires_during_quota_fallback",
        "pool_rotation_probes::pool_stream_preserves_zero_retry_after_when_a_skipped_rate_limit_expires_during_quota_fallback",
        "pool_rotation_probes::pool_stream_rotates_when_requested_retry_delay_exceeds_the_cap",
        "pool_rotation_probes::pool_stream_does_not_rotate_after_partial_output",
        "pool_failure_probes::pool_stream_reports_a_member_that_ends_without_a_final_event",
        "pool_failure_probes::pool_stream_does_not_drain_upstream_while_reader_is_stalled",
        "pool_failure_probes::pool_stream_abort_reports_the_active_member_and_stops_fallback",
        "pool_failure_probes::pool_stream_callback_failure_keeps_active_member_identity",
        "pool_failure_probes::pool_stream_event_failure_keeps_member_identity",
        "pool_failure_probes::pool_stream_rejects_models_not_owned_by_registry",
        "pool_failure_probes::pool_stream_without_runtime_returns_a_clear_error",
        "pool_failure_probes::pool_without_authenticated_members_returns_a_clear_error",
        "pool_rotation_probes::pool_stream_skips_a_member_whose_auth_resolution_fails",
        "pool_rotation_probes::pool_stream_passes_caller_supplied_empty_headers_and_env_to_the_member",
    ] {
        let _output = env_probe::run_probe(test_name, &[]);
    }
}

#[tokio::test]
async fn pool_configuration_skips_empty_and_unresolved_pools_and_keeps_resolved_members() {
    let dir = temp_dir("pool-config-errors");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {},
            "pools": {
                "empty": [],
                "missing": ["missing-provider/missing-model"],
                "partial": ["missing-provider/missing-model", "anthropic/claude-opus-4-8"],
                "nested": ["pool/partial"]
            }
        })
        .to_string(),
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

    assert!(registry.find("pool", "empty").is_none());
    assert!(registry.find("pool", "missing").is_none());
    assert!(registry.find("pool", "nested").is_none());
    assert!(registry.find("pool", "partial").is_some());
    let error = registry.get_error().unwrap().to_utf8().unwrap();
    assert!(error.contains("Pool \"empty\": no members resolve"));
    assert!(error.contains("Pool \"missing\": no members resolve"));
    assert!(error.contains("Pool \"nested\": no members resolve"));
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn pool_configuration_rejects_non_array_and_non_string_member_lists() {
    for (label, pools) in [
        ("pool-members-not-array", json!({"flash": "provider/model"})),
        ("pool-member-not-string", json!({"flash": [42]})),
    ] {
        let dir = temp_dir(label);
        let path = dir.join("models.json");
        fs::write(&path, json!({"providers": {}, "pools": pools}).to_string()).unwrap();
        let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

        assert!(registry.get_error().is_some());
        assert!(registry.find("pool", "flash").is_none());
        fs::remove_dir_all(dir).unwrap();
    }
}

#[tokio::test]
async fn partial_provider_registration_keeps_existing_api_key_and_models() {
    let registry = registry(storage_with(&[]), None).await;
    registry
        .register_provider(
            "partial-provider",
            ProviderConfigInput {
                base_url: Some("https://partial.example.test/v1".into()),
                api_key: Some("retained-key".into()),
                api: Some("openai-completions".to_owned()),
                models: Some(vec![test_model("partial-model").into()]),
                ..Default::default()
            },
        )
        .unwrap();
    registry
        .register_provider(
            "partial-provider",
            ProviderConfigInput {
                headers: Some([("x-proxy".to_owned(), "enabled".into())].into()),
                ..Default::default()
            },
        )
        .unwrap();

    let model = registry.find("partial-provider", "partial-model").unwrap();
    assert!(registry.get_available().unwrap().contains(&model));
    assert!(matches!(
        registry.get_api_key_and_headers(&model).await.unwrap(),
        ResolvedRequestAuth::Ok { api_key: Some(key), headers: Some(headers), .. }
            if key == "retained-key" && headers.get("x-proxy") == Some(&Some("enabled".into()))
    ));
}

#[tokio::test]
async fn stored_auth_entry_that_resolves_to_no_key_does_not_use_models_json_key() {
    let dir = temp_dir("credential-owns-provider");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({"providers": {"credential-owner": {
            "api": "openai-completions",
            "baseUrl": "https://credential-owner.example.test/v1",
            "apiKey": "fallback-key",
            "models": [{"id": "credential-model"}]
        }}})
        .to_string(),
    )
    .unwrap();
    let registry = registry(
        storage_with(&[(
            "credential-owner",
            json!({"type": "api_key", "key": "$PI_TEST_UNSET_AUTH_OWNER_KEY"}),
        )]),
        Some(path.display().to_string()),
    )
    .await;
    let model = registry.find("credential-owner", "credential-model").unwrap();

    assert_eq!(
        registry.get_api_key_and_headers(&model).await.unwrap().error(),
        Some(&JsString::from(
            "Credential for \"credential-owner\" in auth.json resolved to no API key"
        ))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn provider_without_overrides_reports_the_current_required_fields() {
    let dir = temp_dir("provider-no-overrides");
    let path = dir.join("models.json");
    fs::write(&path, r#"{"providers":{"local":{}}}"#).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    assert_eq!(
        registry.get_error().as_ref(),
        Some(&JsString::from(format!(
            "Failed to load models.json: Provider local: must specify \"disabled\", \"disabledModels\", \"baseUrl\", \"headers\", \"apiKey\", \"compat\", \"modelOverrides\", or \"models\".\n\nFile: {}",
            path.display()
        )))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn disabled_models_from_case_variant_provider_keys_combine() {
    let dir = temp_dir("disabled-models-case-variants");
    let path = dir.join("models.json");
    fs::write(
        &path,
        r#"{"providers":{
            "cb-mask":{"api":"openai-completions","baseUrl":"http://127.0.0.1:1/v1","apiKey":"dummy",
                "models":[{"id":"cb-hide-one"},{"id":"cb-hide-two"},{"id":"cb-keep"}],
                "disabledModels":["cb-hide-one"]},
            "CB-MASK":{"disabledModels":["CB-HIDE-TWO"]}
        }}"#,
    )
    .unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

    assert!(registry.get_error().is_none(), "{:?}", registry.get_error());
    let ids: Vec<_> = registry
        .get_all()
        .into_iter()
        .filter(|model| model.provider == "cb-mask")
        .map(|model| model.id)
        .collect();
    assert_eq!(ids, ["cb-keep"]);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn api_key_only_builtin_provider_override_authenticates_builtin_models() {
    let dir = temp_dir("api-key-only-builtin-provider");
    let path = dir.join("models.json");
    fs::write(&path, r#"{"providers":{"anthropic":{"apiKey":"fixture-key"}}}"#).unwrap();
    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;

    assert!(registry.get_error().is_none());
    let anthropic_models = registry
        .get_all()
        .into_iter()
        .filter(|model| model.provider == "anthropic")
        .collect::<Vec<_>>();
    assert!(!anthropic_models.is_empty());
    assert_eq!(
        registry
            .get_available()
            .unwrap()
            .into_iter()
            .filter(|model| model.provider == "anthropic")
            .collect::<Vec<_>>(),
        anthropic_models
    );
    assert!(matches!(
        registry.get_api_key_and_headers(&anthropic_models[0]).await.unwrap(),
        ResolvedRequestAuth::Ok { api_key: Some(api_key), .. } if api_key == "fixture-key"
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn disabled_provider_is_hidden_and_rejects_request_auth() {
    let dir = temp_dir("disabled-provider");
    let path = dir.join("models.json");
    let stored_auth = storage_with(&[("anthropic", json!({"type": "api_key", "key": "anthropic-key"}))]);
    let enabled = registry(Arc::clone(&stored_auth), Some(path.display().to_string())).await;
    let model = enabled.find("anthropic", "claude-opus-4-8").unwrap();
    fs::write(
        &path,
        json!({"providers": {"anthropic": {"disabled": true}}}).to_string(),
    )
    .unwrap();
    let disabled = registry(stored_auth, Some(path.display().to_string())).await;

    assert!(disabled.get_error().is_none());
    assert!(disabled.find("anthropic", "claude-opus-4-8").is_none());
    assert!(!disabled.has_configured_auth(&model).unwrap());
    assert_eq!(
        disabled.get_api_key_and_headers(&model).await.unwrap().error(),
        Some(&JsString::from("Provider \"anthropic\" is disabled in models.json"))
    );
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn model_override_merges_nested_openrouter_routing_fields_and_request_payload() {
    let dir = temp_dir("openrouter-routing-override");
    let path = dir.join("models.json");
    fs::write(
        &path,
        json!({
            "providers": {"openrouter": {
                "compat": {"openRouterRouting": {
                    "max_price": {"prompt": 1, "completion": 2},
                    "sort": {"by": "price", "partition": "model"},
                    "preferred_max_latency": {"p50": 2, "p90": 5},
                    "order": ["anthropic", "together"],
                    "data_collection": "deny"
                }},
                "modelOverrides": {"anthropic/claude-sonnet-4": {
                    "compat": {"openRouterRouting": {
                        "max_price": {"completion": 0.5},
                        "sort": {"by": "latency"},
                        "preferred_max_latency": {"p90": 3},
                        "order": ["together"]
                    }}
                }}
            }}
        })
        .to_string(),
    )
    .unwrap();

    let registry = registry(storage_with(&[]), Some(path.display().to_string())).await;
    let model = registry
        .find("openrouter", "anthropic/claude-sonnet-4")
        .expect("bundled OpenRouter model");
    let expected = json!({
        "max_price": {"prompt": 1, "completion": 0.5},
        "sort": {"by": "latency", "partition": "model"},
        "preferred_max_latency": {"p50": 2, "p90": 3},
        "order": ["together"],
        "data_collection": "deny"
    });
    let compat = serde_json::to_value(model.compat.as_ref().expect("model compat")).unwrap();
    assert_eq!(compat["openRouterRouting"], expected);

    let request_compat = pi_ai::api::openai_completions::get_compat(&model);
    let params = pi_ai::api::openai_completions::build_params(
        &model,
        &empty_context(),
        &pi_ai::request::StreamOptions::default(),
        &pi_ai::api::openai_completions::OpenAICompletionsOptions::default(),
        &request_compat,
        pi_ai::types::CacheRetention::Short,
    );
    let params = serde_json::to_value(params).unwrap();
    assert_eq!(params["provider"], expected);

    fs::remove_dir_all(dir).unwrap();
}
