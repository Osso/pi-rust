use pi_ai::request::CallbackError;
use pi_coding_agent::core::{
    auth_storage::AuthStorage,
    model_registry::ModelRegistry,
    resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions},
    session_manager::SessionManager,
    settings_manager::{SettingsManager, SettingsManagerCreateOptions},
};
use pi_coding_agent::package_manager_cli::{DefaultProjectTrustExtensionsLoader, ProjectTrustExtensionsLoader};
use pi_js_compat::{abort::AbortReason, js_json::JsString};
use serde_json::Value;
use std::sync::{Arc, Mutex};

fn native_error_wire(error: impl Into<CallbackError>) -> Value {
    match error.into().thrown_value() {
        AbortReason::Error(error) | AbortReason::DomException(error) => error.value().to_serde().unwrap(),
        AbortReason::Value(value) => value.to_serde().unwrap(),
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "private HOME-unset sequenced NSS process"]
async fn resource_loader_constructor_nss_child() {
    let operation = std::env::var("PI_RESOURCE_LOADER_CASE").unwrap();
    let cwd = JsString::from(std::env::var("PI_RESOURCE_LOADER_CWD").unwrap());
    let agent_dir = JsString::from(std::env::var("PI_RESOURCE_LOADER_AGENT").unwrap());
    let settings = SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default());
    let auth = AuthStorage::in_memory([] as [(&str, Value); 0]);
    let registry = ModelRegistry::in_memory(auth.clone()).unwrap();
    let session = SessionManager::in_memory(Some(&cwd), None).unwrap();
    std::fs::write(std::env::var_os("PI_TEST_NSS_FAILURE_FILE").unwrap(), "").unwrap();
    let output = match operation.as_str() {
        "sdk" => {
            pi_coding_agent::core::sdk::create_agent_session(pi_coding_agent::core::sdk::CreateAgentSessionOptions {
                no_supervisor: Some(true),
                cwd: Some(cwd),
                agent_dir: Some(agent_dir),
                auth_storage: Some(auth),
                model_registry: Some(registry),
                settings_manager: Some(Arc::new(Mutex::new(settings))),
                session_manager: Some(session),
                ..Default::default()
            })
            .await
            .err()
            .map(native_error_wire)
        }
        "services" => pi_coding_agent::core::agent_session_services::create_agent_session_services(
            pi_coding_agent::core::agent_session_services::CreateAgentSessionServicesOptions {
                cwd,
                agent_dir: Some(agent_dir),
                settings_manager: Some(settings),
                model_registry: Some(registry),
                auth_storage: Some(auth),
                extension_flag_values: None,
                resource_loader_options: None,
                resource_loader: None,
                resource_loader_reload_options: None,
            },
        )
        .await
        .err()
        .map(native_error_wire),
        "trust-loader" => DefaultProjectTrustExtensionsLoader::default()
            .load(&cwd, &agent_dir, &Arc::new(Mutex::new(settings)), &[])
            .await
            .err()
            .map(native_error_wire),
        _ => DefaultResourceLoader::new(DefaultResourceLoaderOptions {
            cwd,
            agent_dir,
            settings_manager: Some(Arc::new(Mutex::new(settings))),
            ..Default::default()
        })
        .err()
        .map(native_error_wire),
    };
    println!("RESULT:{}", output.unwrap_or(Value::Null));
}
