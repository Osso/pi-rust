#[path = "../examples/sdk/12_full_control.rs"]
pub mod full_control;
#[path = "support/sdk_output.rs"]
mod sdk_output;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/sdk_examples.rs"]
mod support;

#[tokio::test]
async fn sdk12_explicit_options_and_private_auth_ignore_custom_models_file() {
    let (home, mut options, _) = support::fixture().await;
    options.model = None;
    options.model_registry = None;
    let agent = home.path().join("agent");
    let auth = r#"{"fixture-path":{"type":"api_key","key":"private-key"}}"#;
    std::fs::write(agent.join("auth.json"), auth).unwrap();
    std::fs::write(agent.join("models.json"),r#"{"providers":{"fixture-path":{"baseUrl":"https://unused.invalid","api":"openai-completions","models":[{"id":"private-model","name":"Private model"}]}}}"#).unwrap();
    let configured = full_control::configure_options(options, Some("test-ephemeral-key"))
        .await
        .unwrap();
    let model = configured.model.unwrap();
    assert_eq!(
        (model.provider.as_str(), model.id.as_str()),
        ("anthropic", "claude-sonnet-4-5")
    );
    assert_eq!(configured.thinking_level, Some(pi_agent_core::ThinkingLevel::Off));
    assert_eq!(configured.tools.unwrap(), ["read", "bash"]);
    let registry = configured.model_registry.unwrap();
    assert!(registry.find("fixture-path", "private-model").is_none());
    assert_eq!(
        registry.get_api_key_for_provider("fixture-path").await.unwrap(),
        Some("private-key".into())
    );
    assert_eq!(
        registry.get_api_key_for_provider("anthropic").await.unwrap(),
        Some("test-ephemeral-key".into())
    );
    assert_eq!(std::fs::read_to_string(agent.join("auth.json")).unwrap(), auth);
    let (_home, options, requests) = support::fixture().await;
    let output = sdk_output::Output::default();
    full_control::run(options, None, output.clone()).await.unwrap();
    assert_eq!(output.text(), "Hello!\n");
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0]["reasoning"].is_null());
    let context = &requests[0]["context"];
    assert!(
        context["systemPrompt"]
            .as_str()
            .unwrap()
            .starts_with("You are a minimal assistant.\nAvailable: read, bash. Be concise.")
    );
    assert_eq!(
        context["messages"][0]["content"][0]["text"],
        "List files in the current directory."
    );
    assert_eq!(
        context["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["read", "bash", "end_turn"]
    );
}
