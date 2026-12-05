use pi_ai::auth::OAuthCredential;
use pi_coding_agent::core::auth_storage::{AuthStorage, InMemoryAuthStorageBackend};
use pi_js_compat::js_json::{self, JsString};
use std::sync::Arc;

const RAW: &str = r#"{"fake":{"type":"oauth","access":"a\ud800","refresh":"r\udfff","expires":0,"\ud800":{"nested":"\udfff"}},"\ud800":{},"�":{}}"#;
#[test]
fn public_getter_preserves_surrogate_values_and_distinct_keys() {
    let backend = Arc::new(InMemoryAuthStorageBackend::new());
    backend.set_value(Some(RAW.into()));
    let storage = AuthStorage::from_storage(backend);
    let value = storage.get("fake").unwrap();
    assert_eq!(
        js_json::stringify_lossless(&value),
        r#"{"type":"oauth","access":"a\ud800","refresh":"r\udfff","expires":0,"\ud800":{"nested":"\udfff"}}"#
    );
    assert_eq!(
        storage.list_providers(),
        ["fake".into(), JsString::from_utf16(vec![0xd800]), "�".into()]
    );
    let credential = OAuthCredential::from_js_value(&value).unwrap();
    assert_eq!(credential.refresh.units(), [114, 0xdfff]);
    assert_eq!(credential.access.units(), [97, 0xd800]);
    assert_eq!(credential.to_js_value(), value);
    storage.set("fake", credential.to_js_value()).unwrap();
    assert_eq!(storage.get("fake").unwrap(), value);
}

#[test]
fn public_missing_get_does_not_add_credentials_to_the_created_auth_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("not-created/auth.json");
    let storage = AuthStorage::create(Some(&JsString::from(path.to_str().unwrap()))).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert_eq!(storage.get("fake"), None);
    assert!(storage.list_providers().is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(before, b"{}");
}
