//! Ports `packages/coding-agent/test/auth-storage.test.ts`.

#[path = "support/auth_refresh_provider.rs"]
mod auth_refresh_provider;

use pi_js_compat::js_json::JsString;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use pi_ai::auth::types::OAuthCredential;
use pi_ai::request::BoxFuture;
use pi_ai::types::ProviderEnv;
use pi_coding_agent::core::auth_storage::{
    AsyncLockOperation, AuthStorage, AuthStorageBackend, FileAuthStorageBackend, GetApiKeyOptions, LockOperation,
    StorageError,
};
use pi_js_compat::js_json::JsValue;
use serde_json::{Map, Value, json};

/// Serialize tests that share process-global config-value caches or environment.
static SHARED_STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SHARED_STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn temp_dir(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-auth-{name}-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_auth(path: &std::path::Path, data: Value) {
    fs::write(path, serde_json::to_string(&data).unwrap()).unwrap();
}

fn api_key(key: &str) -> JsValue {
    pi_js_compat::js_json!({"type": "api_key", "key": key})
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn reads_command_backed_api_key_credentials() {
    let _guard = serial();
    let dir = temp_dir("command-key");
    let auth_path = dir.join("auth.json");
    write_auth(
        &auth_path,
        json!({"anthropic": {"type": "api_key", "key": "!printf 'command-key'"}}),
    );
    let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();
    let key = runtime()
        .block_on(storage.get_api_key("anthropic", GetApiKeyOptions::default()))
        .unwrap();
    assert_eq!(key, Some("command-key".into()));
    assert_eq!(
        storage
            .get("anthropic")
            .unwrap()
            .get("key")
            .unwrap()
            .as_string()
            .unwrap(),
        "!printf 'command-key'"
    );
}

#[test]
fn returns_oauth_credentials_unchanged() {
    let _guard = serial();
    let credential = OAuthCredential::new("refresh-token", "access-token", 1_760_000_000_000.0).to_js_value();
    let storage = AuthStorage::in_memory([("anthropic", credential.clone())]);
    let read = storage.get("anthropic");
    assert_eq!(read, Some(credential));
}

#[test]
fn credential_scoped_environment_takes_precedence_and_stays_inspectable() {
    let _guard = serial();
    let dir = temp_dir("scoped");
    let auth_path = dir.join("auth.json");
    write_auth(
        &auth_path,
        json!({"anthropic": {"type": "api_key", "key": "$SCOPED_KEY", "env": {"SCOPED_KEY": "scoped-value", "REGION": "test-region"}}}),
    );
    let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();
    let key = runtime()
        .block_on(storage.get_api_key("anthropic", GetApiKeyOptions::default()))
        .unwrap();
    assert_eq!(key, Some(JsString::from("scoped-value")));
    let env: ProviderEnv = pi_js_compat::js_json::from_value(&storage.get_provider_env("anthropic").unwrap()).unwrap();
    assert_eq!(env.get("SCOPED_KEY").cloned(), Some(JsString::from("scoped-value")));
    assert_eq!(env.get("REGION").cloned(), Some(JsString::from("test-region")));
}

#[test]
fn set_persists_while_preserving_unrelated_external_edits() {
    let _guard = serial();
    let dir = temp_dir("modify");
    let auth_path = dir.join("auth.json");
    write_auth(&auth_path, json!({"anthropic": {"type": "api_key", "key": "old"}}));
    let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();
    write_auth(
        &auth_path,
        json!({"anthropic": {"type": "api_key", "key": "old"}, "openai": {"type": "api_key", "key": "external"}}),
    );

    storage.set("anthropic", api_key("new")).unwrap();

    let stored: Value = serde_json::from_str(&fs::read_to_string(&auth_path).unwrap()).unwrap();
    assert_eq!(
        stored,
        json!({"anthropic": {"type": "api_key", "key": "new"}, "openai": {"type": "api_key", "key": "external"}})
    );
    let content = fs::read_to_string(&auth_path).unwrap();
    assert!(
        content.ends_with('}') && !content.ends_with("}\n"),
        "no trailing newline: {content:?}"
    );
}

#[test]
fn backend_without_next_keeps_the_current_credential() {
    let _guard = serial();
    let dir = temp_dir("modify-none");
    let auth_path = dir.join("auth.json");
    write_auth(&auth_path, json!({"anthropic": {"type": "api_key", "key": "stored"}}));
    let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();

    let backend = FileAuthStorageBackend::new(&JsString::from(auth_path.to_str().unwrap())).unwrap();
    let before = fs::read(&auth_path).unwrap();
    runtime()
        .block_on(backend.with_lock_async(Box::new(|current| {
            Box::pin(async move {
                assert_eq!(
                    serde_json::from_str::<Value>(current.as_deref().unwrap()).unwrap(),
                    json!({"anthropic":{"type":"api_key","key":"stored"}})
                );
                Ok(None)
            })
        })))
        .unwrap();
    assert_eq!(fs::read(&auth_path).unwrap(), before);
    storage.reload();
    assert_eq!(storage.get("anthropic"), Some(api_key("stored")));
}

#[test]
fn serializes_concurrent_public_sets() {
    let _guard = serial();
    let dir = temp_dir("concurrent");
    let auth_path = dir.join("auth.json");
    write_auth(&auth_path, json!({}));
    let first = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();
    let second = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let peer = Arc::clone(&barrier);
    let left = std::thread::spawn(move || {
        peer.wait();
        first.set("anthropic", api_key("anthropic-key"))
    });
    let right = std::thread::spawn(move || {
        barrier.wait();
        second.set("openai", api_key("openai-key"))
    });
    left.join().unwrap().unwrap();
    right.join().unwrap().unwrap();

    let stored: Value = serde_json::from_str(&fs::read_to_string(&auth_path).unwrap()).unwrap();
    assert_eq!(
        stored,
        json!({"anthropic": {"type": "api_key", "key": "anthropic-key"}, "openai": {"type": "api_key", "key": "openai-key"}})
    );
}

#[test]
fn remove_preserves_other_credentials_and_external_edits() {
    let _guard = serial();
    let dir = temp_dir("delete");
    let auth_path = dir.join("auth.json");
    write_auth(
        &auth_path,
        json!({"anthropic": {"type": "api_key", "key": "anthropic-key"}, "openai": {"type": "api_key", "key": "openai-key"}}),
    );
    let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();
    write_auth(
        &auth_path,
        json!({
            "anthropic": {"type": "api_key", "key": "anthropic-key"},
            "openai": {"type": "api_key", "key": "openai-key"},
            "google": {"type": "api_key", "key": "external-key"}
        }),
    );

    storage.remove("anthropic").unwrap();
    assert_eq!(storage.get("anthropic"), None);
    assert_eq!(storage.get("openai"), Some(api_key("openai-key")));
    assert_eq!(storage.get("google"), Some(api_key("external-key")));
}

#[test]
fn in_memory_storage_implements_the_same_behavior() {
    let _guard = serial();
    let mut data = Map::new();
    data.insert("anthropic".to_owned(), json!({"type": "api_key", "key": "initial"}));
    let storage = AuthStorage::in_memory(data);

    assert_eq!(storage.get("anthropic"), Some(api_key("initial")));
    storage.set("anthropic", api_key("updated")).unwrap();
    assert_eq!(storage.get("anthropic"), Some(api_key("updated")));
    storage.remove("anthropic").unwrap();
    assert_eq!(storage.get("anthropic"), None);
}

#[test]
fn does_not_write_after_a_lock_failure_and_recovers_on_retry() {
    let _guard = serial();
    let dir = temp_dir("lock-failure");
    let auth_path = dir.join("auth.json");
    write_auth(&auth_path, json!({"anthropic": {"type": "api_key", "key": "stored"}}));

    struct FailingOnce {
        inner: FileAuthStorageBackend,
        failed: AtomicUsize,
    }
    impl AuthStorageBackend for FailingOnce {
        fn with_lock(&self, operation: LockOperation<'_>) -> Result<(), StorageError> {
            if self.failed.fetch_add(1, Ordering::SeqCst) == 1 {
                return Err(StorageError::new("lock unavailable"));
            }
            self.inner.with_lock(operation)
        }
        fn with_lock_async(&self, operation: AsyncLockOperation) -> BoxFuture<'_, Result<(), StorageError>> {
            self.inner.with_lock_async(operation)
        }
    }

    let backend = Arc::new(FailingOnce {
        inner: FileAuthStorageBackend::new(&JsString::from(&auth_path.display().to_string())).unwrap(),
        failed: AtomicUsize::new(0),
    });
    let storage = AuthStorage::from_storage(backend);

    let error = storage.set("openai", api_key("new")).unwrap_err();
    assert!(error.to_string().contains("lock unavailable"), "error: {error:?}");
    let stored: Value = serde_json::from_str(&fs::read_to_string(&auth_path).unwrap()).unwrap();
    assert_eq!(stored, json!({"anthropic": {"type": "api_key", "key": "stored"}}));

    storage.set("openai", api_key("new")).unwrap();
    let stored: Value = serde_json::from_str(&fs::read_to_string(&auth_path).unwrap()).unwrap();
    assert_eq!(
        stored,
        json!({"anthropic": {"type": "api_key", "key": "stored"}, "openai": {"type": "api_key", "key": "new"}})
    );
}

#[test]
fn stored_credentials_can_be_read_without_resolving() {
    let _guard = serial();
    let dir = temp_dir("stored");
    let auth_path = dir.join("auth.json");
    write_auth(&auth_path, json!({"anthropic": {"type": "api_key", "key": "$RAW"}}));
    let storage = AuthStorage::create(Some(&JsString::from(auth_path.to_str().unwrap()))).unwrap();
    assert_eq!(storage.get("anthropic"), Some(api_key("$RAW")));
    assert_eq!(storage.get("missing"), None);
    let new_path = dir.join("missing/auth.json");
    let empty = AuthStorage::create(Some(&JsString::from(new_path.to_str().unwrap()))).unwrap();
    assert_eq!(empty.get("anthropic"), None);
    assert_eq!(fs::read_to_string(new_path).unwrap(), "{}");
}

#[test]
fn auth_files_are_private() {
    let _guard = serial();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("modes");
        let auth_path = dir.join("nested/auth.json");
        let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();
        storage.remove("missing").unwrap();
        let file_mode = fs::metadata(&auth_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = fs::metadata(auth_path.parent().unwrap()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
    }
}

#[tokio::test]
async fn settled_waits_for_a_cancelled_refresh_to_persist() {
    use auth_refresh_provider::PROVIDER_ID;
    use pi_ai::oauth::unregister_oauth_provider;

    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    auth_refresh_provider::register_delayed_refresh_provider(started.clone(), release.clone());
    let storage = AuthStorage::in_memory([(
        PROVIDER_ID,
        json!({"type":"oauth","access":"old-access","refresh":"spent-refresh","expires":0}),
    )]);
    let refresh_storage = storage.clone();
    let refresh = tokio::spawn(async move {
        refresh_storage
            .get_api_key(PROVIDER_ID, GetApiKeyOptions::default())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .expect("OAuth refresh must start");
    refresh.abort();
    assert!(refresh.await.unwrap_err().is_cancelled());

    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), storage.settled())
            .await
            .is_err(),
        "settled must wait after the refresh caller is cancelled"
    );
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), storage.settled())
        .await
        .expect("refresh settlement must finish");

    let access = storage
        .get(PROVIDER_ID)
        .and_then(|credential| credential.get("access").and_then(JsValue::as_string).cloned());
    assert_eq!(access, Some(JsString::from("rotated-access")));
    unregister_oauth_provider(PROVIDER_ID);
}

#[test]
fn set_replaces_a_symlinked_auth_file_whole_and_keeps_the_link() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = serial();
    let dir = temp_dir("atomic-save");
    let real = dir.join("synced").join("auth.json");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    write_auth(&real, json!({"anthropic": {"type": "api_key", "key": "old"}}));
    let auth_path = dir.join("auth.json");
    std::os::unix::fs::symlink(&real, &auth_path).unwrap();
    let reader_opened_before_save = fs::File::open(&auth_path).unwrap();
    let storage = AuthStorage::create(Some(&JsString::from(&auth_path.display().to_string()))).unwrap();

    storage.set("anthropic", api_key("new")).unwrap();

    let before: Value = serde_json::from_str(&std::io::read_to_string(reader_opened_before_save).unwrap()).unwrap();
    assert_eq!(before, json!({"anthropic": {"type": "api_key", "key": "old"}}));
    assert!(fs::symlink_metadata(&auth_path).unwrap().file_type().is_symlink());
    let stored: Value = serde_json::from_str(&fs::read_to_string(&real).unwrap()).unwrap();
    assert_eq!(stored, json!({"anthropic": {"type": "api_key", "key": "new"}}));
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
}
