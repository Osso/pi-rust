//! Unit tests for Linux project-worker catalog selection.
//!
//! The worker binary is bind-mounted read-only at `/opt/pi-project/pi-rust`;
//! when the sanitized catalog `/opt/pi-project/models/models.json` exists,
//! registry creation must load it instead of the private per-user catalog
//! (including on `refresh()`), while ordinary sessions and explicit-empty
//! opt-outs stay unchanged. Fixture paths are injected; no real host,
//! address, or deployment config is referenced.

use super::{AuthStorage, ModelRegistry};
use pi_js_compat::js_json::JsString;
use std::path::{Path, PathBuf};

const PROJECT_CATALOG: &str = r#"{
  "providers": {
    "fixture-proxy": {
      "baseUrl": "http://pi-project.invalid/v1",
      "api": "openai-completions",
      "apiKey": "project-socket",
      "models": [{"id": "fixture-model"}]
    }
  }
}"#;

const PRIVATE_CATALOG: &str = r#"{
  "providers": {
    "fixture-private": {
      "baseUrl": "https://fixture.invalid/v1",
      "api": "openai-completions",
      "apiKey": "private-key",
      "models": [{"id": "private-model"}]
    }
  }
}"#;

fn write_catalog(dir: &Path, name: &str, contents: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

fn empty_auth() -> AuthStorage {
    AuthStorage::in_memory([] as [(&str, pi_js_compat::js_json::JsValue); 0])
}

#[test]
fn project_catalog_replaces_requested_path_when_present() {
    let dir = tempfile::tempdir().unwrap();
    let project = write_catalog(dir.path(), "project-models.json", PROJECT_CATALOG);
    let got = ModelRegistry::select_models_path(
        Some(JsString::from("/home/user/.config/pi/agent/models.json")),
        Some(&project),
    );
    assert_eq!(got, Some(JsString::from(project.to_str().unwrap())));
}

#[test]
fn requested_path_kept_when_project_catalog_absent() {
    let got = ModelRegistry::select_models_path(Some(JsString::from("/home/user/models.json")), None);
    assert_eq!(got, Some(JsString::from("/home/user/models.json")));
}

#[test]
fn explicit_empty_path_still_disables_loading_with_project_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let project = write_catalog(dir.path(), "project-models.json", PROJECT_CATALOG);
    assert_eq!(
        ModelRegistry::select_models_path(Some(JsString::default()), Some(&project)),
        None
    );
}

#[test]
fn linux_worker_detection_requires_sandboxed_binary_and_catalog_file() {
    let exe = Path::new("/opt/pi-project/pi-rust");
    let catalog = Path::new("/opt/pi-project/models/models.json");
    assert!(ModelRegistry::is_linux_project_worker(exe, catalog, true));
    assert!(!ModelRegistry::is_linux_project_worker(
        Path::new("/home/osso/.local/bin/pi-rust"),
        catalog,
        true
    ));
    assert!(!ModelRegistry::is_linux_project_worker(exe, catalog, false));
    assert!(!ModelRegistry::is_linux_project_worker(
        Path::new("/opt/pi-project/other"),
        catalog,
        true
    ));
}

#[test]
fn create_with_injected_project_catalog_loads_it_and_refresh_reloads_it() {
    let dir = tempfile::tempdir().unwrap();
    let project = write_catalog(dir.path(), "project-models.json", PROJECT_CATALOG);
    let private = write_catalog(dir.path(), "private-models.json", PRIVATE_CATALOG);

    let registry = ModelRegistry::create_with_catalog(
        empty_auth(),
        Some(JsString::from(private.to_str().unwrap())),
        Some(&project),
    )
    .unwrap();
    assert!(
        registry.find("fixture-proxy", "fixture-model").is_some(),
        "project catalog model must load"
    );
    assert!(
        registry.find("fixture-private", "private-model").is_none(),
        "private catalog must not load"
    );

    std::fs::write(&project, PROJECT_CATALOG.replace("fixture-model", "fixture-model-v2")).unwrap();
    std::fs::write(&private, PRIVATE_CATALOG.replace("private-model", "private-model-v2")).unwrap();
    registry.refresh().unwrap();
    assert!(
        registry.find("fixture-proxy", "fixture-model-v2").is_some(),
        "refresh reloads project catalog"
    );
    assert!(
        registry.find("fixture-proxy", "fixture-model").is_none(),
        "stale project model must be gone"
    );
    assert!(
        registry.find("fixture-private", "private-model-v2").is_none(),
        "refresh must not fall back to the private catalog"
    );
}

#[test]
fn create_without_project_catalog_keeps_private_path() {
    let dir = tempfile::tempdir().unwrap();
    let private = write_catalog(dir.path(), "private-models.json", PRIVATE_CATALOG);
    let registry =
        ModelRegistry::create_with_catalog(empty_auth(), Some(JsString::from(private.to_str().unwrap())), None)
            .unwrap();
    assert!(
        registry.find("fixture-private", "private-model").is_some(),
        "ordinary sessions keep the private catalog"
    );
}
