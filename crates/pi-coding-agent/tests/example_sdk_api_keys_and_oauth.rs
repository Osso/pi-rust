#[path = "../examples/sdk/09_api_keys_and_oauth.rs"]
pub mod api_keys;
#[path = "support/sdk_output.rs"]
mod sdk_output;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/sdk_examples.rs"]
mod support;

#[tokio::test]
async fn sdk09_four_registries_share_only_the_ephemeral_default_key() {
    if std::env::var_os("SDK09_DEFAULT_AUTH_CHILD").is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "sdk09_four_registries_share_only_the_ephemeral_default_key",
                "--nocapture",
            ])
            .env("SDK09_DEFAULT_AUTH_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    assert_default_and_custom_registries().await;
}

async fn assert_default_and_custom_registries() {
    let (a_home, mut a, _) = support::fixture().await;
    let (b_home, mut b, _) = support::fixture().await;
    let (_c_home, c, _) = support::fixture().await;
    let (_d_home, d, _) = support::fixture().await;
    let auth = r#"{"fixture-path":{"type":"api_key","key":"private-key"}}"#;
    let models = r#"{"providers":{"fixture-path":{"baseUrl":"https://unused.invalid","api":"openai-completions","models":[{"id":"private-model","name":"Private model"}]}}}"#;
    for home in [&a_home, &b_home] {
        std::fs::write(home.path().join("agent/auth.json"), auth).unwrap();
        std::fs::write(home.path().join("agent/models.json"), models).unwrap();
    }
    let agent = a_home.path().join("agent");
    pi_js_compat::process_env::set("PI_CODING_AGENT_DIR", agent.to_str().unwrap());
    a.model_registry = None;
    b.model_registry = None;
    let disposed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = disposed.clone();
    let cleanup = pi_ai::session_resources::register_session_resource_cleanup(Box::new(move |id| {
        if let Some(id) = id {
            observed.lock().unwrap().push(id.to_owned());
        }
        Ok(())
    }));
    let output = sdk_output::Output::default();
    let sessions = api_keys::run([a, b, c, d], output.clone()).await.unwrap();
    cleanup.unregister();
    assert_eq!(
        output.text(),
        concat!(
            "Session with default auth storage and model registry\n",
            "Session with custom auth storage location\n",
            "Session with runtime API key override\n",
            "Session with only built-in models\n"
        )
    );
    assert_eq!(
        *disposed.lock().unwrap(),
        sessions
            .iter()
            .map(|session| pi_js_compat::js_json::encode_node_utf8(&session.session_id()))
            .collect::<Vec<_>>()
    );
    for index in [0, 1, 2] {
        let registry = sessions[index].model_registry();
        let model = registry.find("fixture-path", "private-model").unwrap();
        assert_eq!(model.name, "Private model");
        assert!(registry.has_configured_auth(&model).unwrap());
    }
    assert!(
        sessions[3]
            .model_registry()
            .find("fixture-path", "private-model")
            .is_none()
    );
    sessions[0]
        .model_registry()
        .auth_storage()
        .set_runtime_api_key("test-shared-proof", &"shared".into());
    for index in [0, 2, 3] {
        let registry = sessions[index].model_registry();
        assert_eq!(
            registry.get_api_key_for_provider("anthropic").await.unwrap(),
            Some("sk-my-temp-key".into())
        );
        assert!(registry.auth_storage().has_auth("test-shared-proof").unwrap());
    }
    assert!(
        !sessions[1]
            .model_registry()
            .auth_storage()
            .has_auth("test-shared-proof")
            .unwrap()
    );
    for home in [&a_home, &b_home] {
        assert_eq!(
            std::fs::read_to_string(home.path().join("agent/auth.json")).unwrap(),
            auth
        );
    }
}
