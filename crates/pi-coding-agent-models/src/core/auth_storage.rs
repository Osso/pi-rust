//! Port of `packages/coding-agent/src/core/auth-storage.ts`.
//!
//! Existing `auth.json` files require the same file format, the `0600` mode, and the
//! `proper-lockfile` protocol (`<auth.json>.lock`) are part of the contract.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use pi_ai::auth::types::{AuthError, Credential};
use pi_ai::request::BoxFuture;
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use pi_js_compat::node_fs::exists_sync;

use crate::config::get_agent_dir;
use crate::core::config_value::resolve_config_value;
use crate::utils::lockfile::{LockErrorCode, LockOptions, acquire, acquire_sync};
use crate::utils::paths::{node_dirname, normalize_path};
use pi_js_compat::{js_format, js_json};
use tokio::sync::{oneshot, watch};

mod backend;
use backend::lock;

pub use backend::{
    AsyncLockOperation, AuthStorageBackend, FileAuthStorageBackend, InMemoryAuthStorageBackend, LockOperation,
};

const AUTH_FILE_MODE: u32 = 0o600;
const SYNC_LOCK_ATTEMPTS: usize = 10;
const SYNC_LOCK_DELAY: Duration = Duration::from_millis(20);
const AUTH_LOCK_STALE_MS: u64 = 30_000;

/// Failure of a storage backend or of parsing `auth.json`.
#[derive(Debug, Clone, PartialEq)]
pub enum StorageError {
    Failure {
        error: Box<pi_ai::request::CallbackError>,
        cause: Option<Arc<StorageError>>,
    },
    Aborted(Box<pi_ai::request::CallbackError>),
}

impl StorageError {
    pub fn new(message: impl Into<JsString>) -> Self {
        Self::from_callback(pi_ai::request::CallbackError::new(message))
    }
    fn callback(&self) -> &pi_ai::request::CallbackError {
        match self {
            Self::Failure { error, .. } | Self::Aborted(error) => error,
        }
    }
    pub fn message(&self) -> &JsString {
        &self.callback().message
    }
    pub fn thrown_value(&self) -> pi_js_compat::abort::AbortReason {
        self.callback().thrown_value()
    }
    fn from_callback(error: pi_ai::request::CallbackError) -> Self {
        Self::Failure {
            error: Box::new(error),
            cause: None,
        }
    }
    pub fn into_callback(self) -> pi_ai::request::CallbackError {
        match self {
            Self::Failure { error, .. } | Self::Aborted(error) => *error,
        }
    }
    fn from_auth(error: AuthError) -> Self {
        match error {
            AuthError::Aborted(error) => Self::Aborted(error),
            AuthError::Failed(error) => Self::from_callback(*error),
        }
    }
    /// Filesystem text has already crossed the Node byte boundary.
    fn filesystem(message: JsString) -> Self {
        Self::new(message)
    }
    pub fn is_aborted(&self) -> bool {
        matches!(self, Self::Aborted(_))
    }
}

impl From<crate::config::ConfigError> for StorageError {
    fn from(error: crate::config::ConfigError) -> Self {
        Self::from_callback(error.into())
    }
}

impl From<pi_js_compat::node_error::NativeNodeError> for StorageError {
    fn from(error: pi_js_compat::node_error::NativeNodeError) -> Self {
        Self::from_callback(pi_ai::request::CallbackError::from(error))
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&js_json::encode_node_utf8(self.message()))
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Failure { cause, .. } => cause.as_deref().map(|error| error as &dyn std::error::Error),
            Self::Aborted(error) => Some(error.as_ref()),
        }
    }
}

/// Error.message, otherwise JS String(value), which can itself throw.
pub(crate) fn stringify_auth_rejection(
    error: &pi_ai::request::CallbackError,
) -> Result<JsString, pi_ai::request::CallbackError> {
    error.error_or_string_message()
}

pub type AuthStorageData = js_json::JsObject;
use js_json::{JsObject, JsString, JsValue};

/// The JSON.parse message can quote stored credentials, so a parse failure never carries it.
fn parse_auth_data(content: Option<&str>) -> Result<AuthStorageData, StorageError> {
    let Some(content) = content.filter(|s| !s.is_empty()) else {
        return Ok(JsObject::new());
    };
    let value = js_json::parse_lossless(content).map_err(|_| {
        StorageError::from(NativeNodeError::from_constructor(
            NativeErrorClass::SyntaxError,
            "Auth storage is not valid JSON",
        ))
    })?;
    value
        .into_object()
        .ok_or_else(|| StorageError::new("Auth storage must be a JSON object"))
}
fn credential_type(value: &JsValue) -> Option<JsString> {
    value.get("type")?.as_string().cloned()
}

fn parse_api_key_config(credential: &JsValue) -> Result<JsString, StorageError> {
    let message = match credential.get("key") {
        Some(JsValue::String(key)) => return Ok(key.clone()),
        Some(JsValue::Null) => "Cannot read properties of null (reading 'startsWith')",
        None => "Cannot read properties of undefined (reading 'startsWith')",
        _ => "config.startsWith is not a function",
    };
    Err(StorageError::from_callback(
        NativeNodeError::from_constructor(NativeErrorClass::TypeError, message).into(),
    ))
}
fn to_credential(value: &JsValue) -> Result<Credential, StorageError> {
    js_json::from_value(value).map_err(|error| StorageError::new(error.to_string()))
}
fn oauth_value(value: &pi_ai::oauth::OAuthCredentials) -> JsValue {
    let credential = value.to_js_value();
    let mut fields = JsObject::new();
    fields.insert("type".into(), JsValue::String("oauth".into()));
    fields.extend(
        credential
            .as_object()
            .expect("typed OAuth credential is an object")
            .clone(),
    );
    JsValue::Object(fields)
}
fn source_now_millis() -> f64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}
#[derive(Clone)]
pub struct GetApiKeyOptions {
    pub include_fallback: bool,
    pub throw_on_refresh_failure: bool,
}
impl Default for GetApiKeyOptions {
    fn default() -> Self {
        Self {
            include_fallback: true,
            throw_on_refresh_failure: false,
        }
    }
}
#[derive(Default)]
struct SourceAuthState {
    data: AuthStorageData,
    runtime_overrides: std::collections::HashMap<String, JsString>,
    load_error: Option<StorageError>,
    errors: Vec<StorageError>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthStatus {
    pub configured: bool,
    pub source: Option<String>,
    pub label: Option<JsString>,
}
#[derive(Clone)]
pub struct AuthStorage {
    storage: Arc<dyn AuthStorageBackend>,
    source_state: Arc<Mutex<SourceAuthState>>,
    pending_refreshes: Arc<Mutex<PendingRefreshes>>,
}

#[derive(Default)]
struct PendingRefreshes {
    next_id: u64,
    active: std::collections::HashMap<u64, watch::Receiver<bool>>,
}

struct PendingRefreshGuard {
    pending_refreshes: Arc<Mutex<PendingRefreshes>>,
    id: u64,
    completion: watch::Sender<bool>,
}

impl Drop for PendingRefreshGuard {
    fn drop(&mut self) {
        let _ = self.completion.send(true);
        lock(&self.pending_refreshes).active.remove(&self.id);
    }
}

impl AuthStorage {
    pub fn create(auth_path: Option<&JsString>) -> Result<Self, crate::config::ConfigError> {
        let path = match auth_path {
            Some(path) => path.clone(),
            None => default_auth_path()?,
        };
        Ok(Self::from_storage(Arc::new(FileAuthStorageBackend::new(&path)?)))
    }
    pub fn from_storage(storage: Arc<dyn AuthStorageBackend>) -> Self {
        let pending_refreshes = Arc::new(Mutex::new(PendingRefreshes::default()));
        let store = Self {
            storage,
            source_state: Arc::new(Mutex::new(SourceAuthState::default())),
            pending_refreshes,
        };
        store.reload();
        store
    }
    /// Snapshots pending OAuth refreshes at call time and waits for their credential writes.
    pub fn settled(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let pending = lock(&self.pending_refreshes)
            .active
            .values()
            .cloned()
            .collect::<Vec<_>>();
        async move {
            for mut refresh in pending {
                while !*refresh.borrow_and_update() {
                    if refresh.changed().await.is_err() {
                        break;
                    }
                }
            }
        }
    }
    fn spawn_expired_oauth_lookup(
        &self,
        provider_id: String,
        provider: Arc<dyn pi_ai::oauth::OAuthProviderInterface>,
        options: GetApiKeyOptions,
    ) -> oneshot::Receiver<Result<Option<JsString>, StorageError>> {
        let storage = self.clone();
        let pending_refreshes = self.pending_refreshes.clone();
        let (completion, waiter) = watch::channel(false);
        let id = {
            let mut pending = lock(&pending_refreshes);
            let id = pending.next_id;
            pending.next_id = pending.next_id.wrapping_add(1);
            pending.active.insert(id, waiter);
            id
        };
        let (sender, receiver) = oneshot::channel();
        tokio::spawn(async move {
            let _pending = PendingRefreshGuard {
                pending_refreshes,
                id,
                completion,
            };
            let result = storage
                .get_api_key_after_oauth_refresh(&provider_id, provider, options)
                .await;
            let _ = sender.send(result);
        });
        receiver
    }
    pub fn in_memory<K: Into<JsString>, V: Into<JsValue>>(data: impl IntoIterator<Item = (K, V)>) -> Self {
        let data = data
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        let backend = Arc::new(InMemoryAuthStorageBackend::new());
        backend.set_value(Some(js_json::stringify_lossless_pretty(&JsValue::Object(data))));
        Self::from_storage(backend)
    }
    pub fn get(&self, provider: impl Into<JsString>) -> Option<JsValue> {
        lock(&self.source_state).data.get(&provider.into()).cloned()
    }
    pub fn get_all(&self) -> AuthStorageData {
        lock(&self.source_state).data.clone()
    }
    pub fn list_providers(&self) -> Vec<JsString> {
        ordered_provider_ids(&lock(&self.source_state).data)
    }
    pub fn has(&self, provider: impl Into<JsString>) -> bool {
        lock(&self.source_state).data.contains_key(&provider.into())
    }
    pub fn get_provider_env(&self, provider: &str) -> Option<JsValue> {
        let credential = self.get(provider)?;
        if !credential_type(&credential).is_some_and(|tag| tag == "api_key") {
            return None;
        }
        credential.get("env").cloned()
    }
    pub fn set_runtime_api_key(&self, provider: &str, api_key: &JsString) {
        lock(&self.source_state)
            .runtime_overrides
            .insert(provider.to_owned(), api_key.to_owned());
    }
    pub fn remove_runtime_api_key(&self, provider: &str) {
        lock(&self.source_state).runtime_overrides.remove(provider);
    }
    pub fn has_auth(&self, provider: &str) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
        let state = lock(&self.source_state);
        Ok(state.runtime_overrides.contains_key(provider)
            || state
                .data
                .get(&JsString::from(provider))
                .is_some_and(js_json::is_truthy)
            || pi_ai::env_api_keys::get_env_api_key(provider, None)?.is_some())
    }
    pub fn get_auth_status(&self, provider: &str) -> AuthStatus {
        let source = lock(&self.source_state);
        if source
            .data
            .get(&JsString::from(provider))
            .is_some_and(js_json::is_truthy)
        {
            return AuthStatus {
                configured: true,
                source: Some("stored".into()),
                label: None,
            };
        }
        if source.runtime_overrides.contains_key(provider) {
            return AuthStatus {
                configured: false,
                source: Some("runtime".into()),
                label: Some("--api-key".into()),
            };
        }
        if let Some(label) = pi_ai::env_api_keys::find_env_keys(provider, None).and_then(|k| k.into_iter().next()) {
            return AuthStatus {
                configured: false,
                source: Some("environment".into()),
                label: Some(label.into()),
            };
        }
        AuthStatus {
            configured: false,
            source: None,
            label: None,
        }
    }
    fn record_error(&self, error: StorageError) -> Result<(), StorageError> {
        let normalized = match error.thrown_value() {
            pi_js_compat::abort::AbortReason::Value(_) => {
                StorageError::new(stringify_auth_rejection(error.callback()).map_err(StorageError::from_callback)?)
            }
            _ => error,
        };
        lock(&self.source_state).errors.push(normalized);
        Ok(())
    }
    pub fn drain_errors(&self) -> Vec<StorageError> {
        std::mem::take(&mut lock(&self.source_state).errors)
    }
    pub fn reload(&self) {
        let mut parsed = None;
        let outcome = self.storage.with_lock(Box::new(|current| {
            parsed = Some(parse_auth_data(current));
            Ok(None)
        }));
        let result = outcome.and_then(|()| parsed.expect("backend must invoke callback"));
        let mut state = lock(&self.source_state);
        match result {
            Ok(data) => {
                state.data = data;
                state.load_error = None;
            }
            Err(error) => {
                state.load_error = Some(error.clone());
                state.errors.push(error);
            }
        }
    }
    fn persist_provider_change(&self, provider: JsString, credential: Option<JsValue>) -> Result<(), StorageError> {
        if lock(&self.source_state).load_error.is_some() {
            self.reload();
        }
        let load_error = lock(&self.source_state).load_error.clone();
        if let Some(error) = load_error {
            let error = StorageError::new(format!(
                "Cannot update auth storage because it could not be loaded: {error}"
            ));
            self.record_error(error.clone())?;
            return Err(error);
        }
        let mut merged = None;
        let result = self.storage.with_lock(Box::new(|current| {
            let mut data = parse_auth_data(current)?;
            if let Some(value) = credential {
                data.insert(provider, value);
            } else {
                data.shift_remove(&provider);
            }
            let content = js_json::stringify_lossless_pretty(&JsValue::Object(data.clone()));
            merged = Some(data);
            Ok(Some(content))
        }));
        if let Err(error) = result {
            self.record_error(error.clone())?;
            return Err(error);
        }
        let mut state = lock(&self.source_state);
        state.data = merged.expect("backend must invoke callback");
        state.load_error = None;
        Ok(())
    }
    pub fn set(&self, provider: impl Into<JsString>, credential: impl Into<JsValue>) -> Result<(), StorageError> {
        self.persist_provider_change(provider.into(), Some(credential.into()))
    }
    pub fn remove(&self, provider: impl Into<JsString>) -> Result<(), StorageError> {
        self.persist_provider_change(provider.into(), None)
    }
    pub fn logout(&self, provider: &str) -> Result<(), StorageError> {
        self.remove(provider)
    }
    pub async fn login(
        &self,
        id: &str,
        callbacks: Arc<dyn pi_ai::oauth::OAuthLoginCallbacks>,
    ) -> Result<(), StorageError> {
        let provider = pi_ai::oauth::get_oauth_provider(id)
            .ok_or_else(|| StorageError::new(format!("Unknown OAuth provider: {id}")))?;
        let value = provider.login(callbacks).await.map_err(StorageError::from_auth)?;
        self.persist_login(id.into(), oauth_value(&value)).await
    }

    /// Wait asynchronously for another process's credential refresh to release the file lock.
    async fn persist_login(&self, id: JsString, credential: JsValue) -> Result<(), StorageError> {
        let merged = Arc::new(Mutex::new(None));
        let captured = merged.clone();
        let result = self
            .storage
            .with_lock_async(Box::new(move |current| {
                Box::pin(async move {
                    let mut data = parse_auth_data(current.as_deref())?;
                    data.insert(id, credential);
                    let content = js_json::stringify_lossless_pretty(&JsValue::Object(data.clone()));
                    *lock(&captured) = Some(data);
                    Ok(Some(content))
                })
            }))
            .await;
        if let Err(error) = result {
            self.record_error(error.clone())?;
            return Err(error);
        }
        let mut state = lock(&self.source_state);
        state.data = lock(&merged).take().expect("backend must invoke callback");
        state.load_error = None;
        Ok(())
    }
    pub fn get_oauth_providers(&self) -> Vec<Arc<dyn pi_ai::oauth::OAuthProviderInterface>> {
        pi_ai::oauth::get_oauth_providers()
    }
    async fn refresh_oauth_token_with_lock(
        &self,
        provider_id: &str,
    ) -> Result<Option<pi_ai::oauth::OAuthApiKey>, StorageError> {
        let Some(provider) = pi_ai::oauth::get_oauth_provider(provider_id) else {
            return Ok(None);
        };
        let rotated = Arc::new(Mutex::new(None));
        let captured = rotated.clone();
        let result = Arc::new(Mutex::new(None));
        let captured_result = result.clone();
        let source = self.source_state.clone();
        let id = provider_id.to_owned();
        let refresh = self
            .storage
            .with_lock_async(Box::new(move |current| {
                Box::pin(async move {
                    refresh_locked_credentials(current.as_deref(), &id, &provider, &source, &captured, &captured_result)
                        .await
                })
            }))
            .await;
        match refresh {
            Ok(()) => Ok(lock(&result).take()),
            Err(error) => {
                let Some(rotated) = lock(&rotated).take() else {
                    return Err(error);
                };
                self.record_error(error)?;
                self.set(provider_id, oauth_value(&rotated.new_credentials))?;
                Ok(Some(rotated))
            }
        }
    }
    async fn get_api_key_after_oauth_refresh(
        &self,
        provider_id: &str,
        provider: Arc<dyn pi_ai::oauth::OAuthProviderInterface>,
        options: GetApiKeyOptions,
    ) -> Result<Option<JsString>, StorageError> {
        match self.refresh_oauth_token_with_lock(provider_id).await {
            Ok(Some(result)) => Ok(Some(result.api_key)),
            Ok(None) => Self::get_api_key_fallback(provider_id, &options),
            Err(error) => self.recover_oauth_refresh_failure(provider_id, &provider, &options, error),
        }
    }

    fn recover_oauth_refresh_failure(
        &self,
        provider_id: &str,
        provider: &Arc<dyn pi_ai::oauth::OAuthProviderInterface>,
        options: &GetApiKeyOptions,
        error: StorageError,
    ) -> Result<Option<JsString>, StorageError> {
        self.record_error(error.clone())?;
        self.reload();
        let reloaded = lock(&self.source_state).load_error.is_none();
        if let Some(updated) = self.get(provider_id).filter(|_| reloaded)
            && credential_type(&updated).is_some_and(|tag| tag == "oauth")
        {
            let updated = to_credential(&updated)?.into_oauth().expect("checked OAuth");
            if source_now_millis() < updated.expires {
                return provider
                    .get_api_key(&updated)
                    .map(Some)
                    .map_err(StorageError::from_callback);
            }
        }
        if options.throw_on_refresh_failure {
            let reason = stringify_auth_rejection(error.callback()).map_err(StorageError::from_callback)?;
            let wrapped = StorageError::Failure {
                error: Box::new(pi_ai::request::CallbackError::new(js_format!(
                    "Authentication failed for \"{}\": {}. Run '/login {}' to re-authenticate.",
                    provider_id,
                    reason,
                    provider_id
                ))),
                cause: Some(Arc::new(error)),
            };
            return Err(wrapped);
        }
        Ok(None)
    }

    fn get_api_key_fallback(provider_id: &str, options: &GetApiKeyOptions) -> Result<Option<JsString>, StorageError> {
        if !options.include_fallback {
            return Ok(None);
        }
        pi_ai::env_api_keys::get_env_api_key(provider_id, None)
            .map_err(|error| StorageError::from_callback(pi_ai::request::CallbackError::from_rejection(error.into())))
    }

    /// Public key lookup preserves the provider's UTF-16 result unchanged.
    pub async fn get_api_key(
        &self,
        provider_id: &str,
        options: GetApiKeyOptions,
    ) -> Result<Option<JsString>, StorageError> {
        let runtime = lock(&self.source_state).runtime_overrides.get(provider_id).cloned();
        if runtime.as_ref().is_some_and(|k| !k.is_empty()) {
            return Ok(runtime);
        }
        if let Some(value) = self.get(provider_id) {
            match credential_type(&value).as_ref() {
                Some(tag) if tag == "api_key" => {
                    let key = parse_api_key_config(&value)?;
                    let env = self
                        .get_provider_env(provider_id)
                        .map(|value| js_json::from_value::<std::collections::HashMap<String, JsString>>(&value))
                        .transpose()
                        .map_err(|e| StorageError::new(e.to_string()))?;
                    return Ok(resolve_config_value(&key, env.as_ref()));
                }
                Some(tag) if tag == "oauth" => {
                    let Some(provider) = pi_ai::oauth::get_oauth_provider(provider_id) else {
                        return Ok(None);
                    };
                    let credential = to_credential(&value)?.into_oauth().expect("checked OAuth");
                    if source_now_millis() < credential.expires {
                        return provider
                            .get_api_key(&credential)
                            .map(Some)
                            .map_err(StorageError::from_callback);
                    }
                    return self
                        .spawn_expired_oauth_lookup(provider_id.to_owned(), provider, options)
                        .await
                        .map_err(|error| StorageError::new(error.to_string()))?;
                }
                _ => {}
            }
        }
        Self::get_api_key_fallback(provider_id, &options)
    }
}

async fn refresh_locked_credentials(
    current: Option<&str>,
    id: &str,
    provider: &Arc<dyn pi_ai::oauth::OAuthProviderInterface>,
    source: &Mutex<SourceAuthState>,
    rotated: &Mutex<Option<pi_ai::oauth::OAuthApiKey>>,
    result: &Mutex<Option<pi_ai::oauth::OAuthApiKey>>,
) -> Result<Option<String>, StorageError> {
    let mut data = parse_auth_data(current)?;
    update_loaded_credentials(source, data.clone());
    let Some(value) = data
        .get(&JsString::from(id))
        .filter(|value| credential_type(value).is_some_and(|tag| tag == "oauth"))
    else {
        return Ok(None);
    };
    let credential = to_credential(value)?.into_oauth().expect("checked OAuth");
    if source_now_millis() < credential.expires {
        *lock(result) = Some(pi_ai::oauth::OAuthApiKey {
            api_key: provider.get_api_key(&credential).map_err(StorageError::from_callback)?,
            new_credentials: credential,
        });
        return Ok(None);
    }
    let credentials = std::collections::HashMap::from([(id.to_owned(), credential)]);
    let Some(refreshed) = pi_ai::oauth::get_oauth_api_key(id, &credentials)
        .await
        .map_err(StorageError::from_auth)?
    else {
        return Ok(None);
    };
    *lock(rotated) = Some(refreshed.clone());
    data.insert(id.into(), oauth_value(&refreshed.new_credentials));
    let content = js_json::stringify_lossless_pretty(&JsValue::Object(data.clone()));
    update_loaded_credentials(source, data);
    *lock(result) = Some(refreshed);
    Ok(Some(content))
}

fn update_loaded_credentials(source: &Mutex<SourceAuthState>, data: AuthStorageData) {
    let mut state = lock(source);
    state.data = data;
    state.load_error = None;
}

pub fn ordered_provider_ids(data: &AuthStorageData) -> Vec<JsString> {
    js_json::object_entries_lossless(data)
        .into_iter()
        .map(|(key, _)| key.clone())
        .collect()
}
pub fn default_auth_path() -> Result<JsString, crate::config::ConfigError> {
    Ok(crate::utils::paths::node_join(get_agent_dir()?, "auth.json"))
}

#[cfg(all(test, unix))]
mod command_key_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::{AuthStorage, GetApiKeyOptions, JsString};

    #[tokio::test]
    async fn key_command_starts_with_a_scoped_path_that_has_no_shell() {
        let directory = tempfile::tempdir().expect("test credential directory");
        let helper = directory.path().join("get-openai-key");
        fs::write(
            &helper,
            "#!/bin/sh\n[ \"$PATH\" = \"${0%/*}\" ] || exit 1\nprintf '  scoped-key\\n'\n",
        )
        .expect("write credential helper");
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).expect("make credential helper executable");
        let auth_path = directory.path().join("auth.json");
        let data = serde_json::json!({
            "openai": {
                "type": "api_key",
                "key": "!\"$PI_TEST_AUTH_HELPER\"",
                "env": {"PATH": directory.path(), "PI_TEST_AUTH_HELPER": helper},
            },
        });
        fs::write(&auth_path, data.to_string()).expect("write auth.json");
        let auth_path = JsString::from(auth_path.to_str().expect("UTF-8 auth path"));
        let auth = AuthStorage::create(Some(&auth_path)).expect("open auth.json");
        let key = auth.get_api_key("openai", GetApiKeyOptions::default()).await.unwrap();
        assert_eq!(key, Some(JsString::from("scoped-key")));
    }
}
