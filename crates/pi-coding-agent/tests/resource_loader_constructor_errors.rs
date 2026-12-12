#![cfg(target_os = "linux")]

#[path = "support/passwd_failure.rs"]
mod passwd_failure;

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

#[test]
fn home_lookup_failure_survives_loader_construction() {
    let root = tempfile::tempdir().unwrap();
    let library = passwd_failure::compile(root.path());
    for operation in ["constructor", "sdk", "services", "trust-loader"] {
        let work = root.path().join(operation);
        let agent = work.join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "resource_loader_constructor_nss_child",
                "--nocapture",
            ])
            .current_dir(&work)
            .env_remove("HOME")
            .env("PI_CODING_AGENT_DIR", &agent)
            .env("PI_RESOURCE_LOADER_CASE", operation)
            .env("LD_PRELOAD", &library)
            .env("PI_TEST_PASSWD_HOME", &work)
            .env("PI_TEST_PASSWD_FAILURE_FILE", work.join("fail-lookup"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("NSS_ERROR_CHECKED"),
            "{operation}: {child:?}"
        );
    }
}

fn thrown_value(error: impl Into<CallbackError>) -> AbortReason {
    error.into().thrown_value()
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "private HOME-unset sequenced NSS process"]
async fn resource_loader_constructor_nss_child() {
    let operation = std::env::var("PI_RESOURCE_LOADER_CASE").unwrap();
    let cwd = pi_js_compat::process_cwd::cwd().unwrap();
    let agent_dir = JsString::from(std::env::var("PI_CODING_AGENT_DIR").unwrap());
    let settings = SettingsManager::in_memory(Default::default(), SettingsManagerCreateOptions::default());
    let auth = AuthStorage::in_memory([] as [(&str, Value); 0]);
    let registry = ModelRegistry::in_memory(auth.clone()).unwrap();
    let session = SessionManager::in_memory(Some(&cwd), None).unwrap();
    // Only fail lookups after the in-memory dependencies are ready.
    std::fs::write(std::env::var_os("PI_TEST_PASSWD_FAILURE_FILE").unwrap(), "").unwrap();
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
            .map(thrown_value)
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
        .map(thrown_value),
        "trust-loader" => DefaultProjectTrustExtensionsLoader::default()
            .load(&cwd, &agent_dir, &Arc::new(Mutex::new(settings)), &[])
            .await
            .err()
            .map(thrown_value),
        "constructor" => DefaultResourceLoader::new(DefaultResourceLoaderOptions {
            cwd,
            agent_dir,
            settings_manager: Some(Arc::new(Mutex::new(settings))),
            ..Default::default()
        })
        .err()
        .map(thrown_value),
        _ => panic!("unknown loader operation {operation}"),
    };
    let expected = pi_js_compat::node_os::homedir_system_error(-5, "EIO", "i/o error");
    assert_eq!(output, Some(AbortReason::Error(expected)), "{operation}");
    println!("NSS_ERROR_CHECKED");
}
