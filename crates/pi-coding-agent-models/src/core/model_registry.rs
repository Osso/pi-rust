//! Synchronous model catalog and live AuthStorage queries.

mod custom_config;
mod loading;
use custom_config::{
    apply_model_override, disabled_models_from_config, disabled_providers_from_config, is_model_disabled_in,
    merge_model_compat, parse_custom_model, parse_pool_configs, store_model_headers, store_request_config,
    store_typed_model_headers, validate_config, validate_model_header_names,
};
#[path = "model_pool.rs"]
mod model_pool;
mod provider_registration;
use provider_registration::{upsert_provider_config, validate_cached_compat};
mod registered_providers;
mod request_auth;
mod schema;
use model_pool::{ModelPools, PoolConfigs};
use registered_providers::RegisteredProviders;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use indexmap::IndexMap;
use pi_ai::compat::{self, ApiProvider};
use pi_ai::oauth::{OAuthCredentials, OAuthLoginCallbacks, OAuthProviderInterface};
use pi_ai::request::{BoxFuture, CallbackError, SimpleStreamOptions};
use pi_ai::types::{
    Context, Modality, Model, ModelCompat, ModelCost, ProviderEnv, ProviderHeaders, ThinkingLevelMap,
    spread_compat_properties,
};
use pi_ai::utils::event_stream::AssistantMessageEventStream;
use pi_ai::utils::headers::validate_opaque_header_names;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};
use pi_js_compat::minimatch::{Minimatch, MinimatchOptions, compile_minimatch};
use serde::{Deserialize, Serialize};

use crate::core::auth_storage::{AuthStatus, AuthStorage, GetApiKeyOptions, StorageError, stringify_auth_rejection};
use crate::core::config_value::{
    get_config_value_env_var_names, is_command_config_value, is_config_value_configured, resolve_config_value_or_throw,
    resolve_config_value_uncached, resolve_headers_or_throw,
};

/// Linux project-worker binary (read-only bind mount of the deployed binary).
#[cfg(any(test, target_os = "linux"))]
const PROJECT_WORKER_BINARY: &str = "/opt/pi-project/pi-rust";
/// Sanitized read-only catalog mounted into every project worker.
#[cfg(any(test, target_os = "linux"))]
const PROJECT_MODELS_PATH: &str = "/opt/pi-project/models/models.json";

pub use model_pool::PoolMemberStream;

pub use crate::core::config_value::clear_config_value_cache as clear_api_key_cache;

pub type StreamSimpleFn = Arc<
    dyn Fn(Model, Context, Option<SimpleStreamOptions>) -> Result<AssistantMessageEventStream, CallbackError>
        + Send
        + Sync,
>;
pub type ExtensionOAuthLoginFn = Arc<
    dyn Fn(Arc<dyn OAuthLoginCallbacks>) -> BoxFuture<'static, Result<OAuthCredentials, pi_ai::auth::AuthError>>
        + Send
        + Sync,
>;
pub type ExtensionOAuthRefreshFn = Arc<
    dyn Fn(OAuthCredentials, AbortSignal) -> BoxFuture<'static, Result<OAuthCredentials, pi_ai::auth::AuthError>>
        + Send
        + Sync,
>;
pub type ModifyModelsFn = Arc<dyn Fn(Vec<Model>, &OAuthCredentials) -> Result<Vec<Model>, CallbackError> + Send + Sync>;

pub type ExtensionOAuthApiKeyFn = Arc<dyn Fn(&OAuthCredentials) -> Result<JsString, CallbackError> + Send + Sync>;

#[derive(Clone)]
pub struct ExtensionOAuthConfig {
    pub name: String,
    pub uses_callback_server: Option<bool>,
    pub login: ExtensionOAuthLoginFn,
    pub refresh_token: ExtensionOAuthRefreshFn,
    pub get_api_key: ExtensionOAuthApiKeyFn,
    pub modify_models: Option<ModifyModelsFn>,
}

/// Inline model object for provider configuration. Absence and an explicit
/// empty endpoint remain distinct; fields outside this object are not carried.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelInput {
    pub id: String,
    pub name: JsString,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<JsString>,
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level_map: Option<ThinkingLevelMap>,
    pub input: Vec<Modality>,
    pub cost: ModelCost,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub context_window: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    pub max_tokens: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<IndexMap<String, JsString>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "js_json::deserialize_present"
    )]
    pub compat: Option<JsValue>,
}

impl From<Model> for ProviderModelInput {
    fn from(model: Model) -> Self {
        // Frozen936-950 copies only these fields, not the input Model's root
        // properties, samplingParams or autoCompactionThreshold. No JSON copy.
        Self {
            id: model.id,
            name: model.name,
            api: Some(model.api),
            base_url: Some(model.base_url),
            reasoning: model.reasoning,
            thinking_level_map: model.thinking_level_map,
            input: model.input,
            cost: model.cost,
            context_window: model.context_window,
            max_tokens: model.max_tokens,
            headers: model.headers,
            compat: model.compat.map(|compat| compat.to_raw_value()),
        }
    }
}

/// Extension provider registration.
#[derive(Clone, Default)]
pub struct ProviderConfigInput {
    pub name: Option<JsString>,
    pub base_url: Option<JsString>,
    pub api_key: Option<JsString>,
    pub api: Option<String>,
    pub stream_simple: Option<StreamSimpleFn>,
    pub headers: Option<IndexMap<String, JsString>>,
    pub auth_header: Option<bool>,
    pub oauth: Option<ExtensionOAuthConfig>,
    /// auth.json entries whose stored login authenticates this provider, for a
    /// provider that keeps its logins under other IDs (`claude-bridge:<account>`).
    pub login_providers: Option<Vec<String>>,
    pub models: Option<Vec<ProviderModelInput>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedRequestAuth {
    Ok {
        api_key: Option<JsString>,
        headers: Option<ProviderHeaders>,
        env: Option<ProviderEnv>,
    },
    Err {
        error: JsString,
    },
}
impl ResolvedRequestAuth {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok { .. })
    }
    pub fn error(&self) -> Option<&JsString> {
        match self {
            Self::Ok { .. } => None,
            Self::Err { error } => Some(error),
        }
    }
}

#[derive(Clone, Default)]
struct ProviderRequestConfig {
    api_key: Option<JsString>,
    headers: Option<IndexMap<String, JsString>>,
    auth_header: bool,
}
#[derive(Default)]
struct RegistryState {
    catalog_models: Vec<Model>,
    models: Vec<Model>,
    pool_configs: PoolConfigs,
    pool_error: Option<JsString>,
    disabled_providers: HashSet<String>,
    disabled_models: IndexMap<String, Vec<Minimatch>>,
    provider_requests: IndexMap<String, ProviderRequestConfig>,
    /// Headers per `(provider, model id)`; a pair key keeps `a`+`b:c` apart from `a:b`+`c`.
    model_headers: IndexMap<(String, String), IndexMap<String, JsString>>,
    registered: RegisteredProviders,
    error: Option<JsString>,
}

#[derive(Clone)]
pub struct ModelRegistry {
    auth_storage: AuthStorage,
    models_path: Option<JsString>,
    state: Arc<Mutex<RegistryState>>,
    model_pools: ModelPools,
}
fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().expect("model registry lock poisoned")
}

#[cfg(test)]
#[path = "model_registry/project_catalog_tests.rs"]
mod project_catalog_tests;

impl ModelRegistry {
    pub fn create(auth_storage: AuthStorage, models_path: Option<JsString>) -> Result<Self, CallbackError> {
        let requested = match models_path {
            Some(path) => path,
            None => crate::utils::paths::node_join(crate::config::get_agent_dir()?, "models.json"),
        };
        Self::create_with_catalog(
            auth_storage,
            Some(requested),
            Self::detected_project_catalog().as_deref(),
        )
    }
    /// Creates a registry against an explicitly injected project catalog.
    pub(super) fn create_with_catalog(
        auth_storage: AuthStorage,
        requested: Option<JsString>,
        project_catalog: Option<&std::path::Path>,
    ) -> Result<Self, CallbackError> {
        let path = Self::select_models_path(requested, project_catalog);
        let path = match path {
            Some(path) => Some(crate::utils::paths::normalize_path(path, &Default::default())?),
            None => None,
        };
        Self::with_path(auth_storage, path)
    }
    /// Picks the catalog path: a present project catalog replaces any
    /// non-empty requested (private) path; an explicit empty path keeps
    /// loading disabled; otherwise the requested path is kept.
    pub(super) fn select_models_path(
        requested: Option<JsString>,
        project_catalog: Option<&std::path::Path>,
    ) -> Option<JsString> {
        let requested = requested?;
        if requested.is_empty() {
            return None;
        }
        match project_catalog {
            Some(catalog) => Some(JsString::from(catalog.to_str()?)),
            None => Some(requested),
        }
    }
    /// True only for the sandboxed Linux project worker with its catalog present.
    #[cfg(any(test, target_os = "linux"))]
    pub(super) fn is_linux_project_worker(
        exe: &std::path::Path,
        catalog: &std::path::Path,
        catalog_exists: bool,
    ) -> bool {
        exe == std::path::Path::new(PROJECT_WORKER_BINARY)
            && catalog == std::path::Path::new(PROJECT_MODELS_PATH)
            && catalog_exists
    }
    #[cfg(target_os = "linux")]
    fn detected_project_catalog() -> Option<std::path::PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let catalog = std::path::PathBuf::from(PROJECT_MODELS_PATH);
        Self::is_linux_project_worker(&exe, &catalog, catalog.is_file()).then_some(catalog)
    }
    #[cfg(not(target_os = "linux"))]
    fn detected_project_catalog() -> Option<std::path::PathBuf> {
        None
    }
    pub fn in_memory(auth_storage: AuthStorage) -> Result<Self, CallbackError> {
        Self::with_path(auth_storage, None)
    }
    fn with_path(auth_storage: AuthStorage, models_path: Option<JsString>) -> Result<Self, CallbackError> {
        let state = Arc::new(Mutex::new(RegistryState::default()));
        let model_pools = ModelPools::new(auth_storage.clone(), &state);
        let registry = Self {
            auth_storage,
            models_path,
            state,
            model_pools,
        };
        registry.load_models()?;
        Ok(registry)
    }
    pub fn auth_storage(&self) -> &AuthStorage {
        &self.auth_storage
    }
    pub fn refresh(&self) -> Result<(), CallbackError> {
        self.auth_storage.reload();
        {
            let mut state = lock(&self.state);
            state.provider_requests.clear();
            state.model_headers.clear();
            state.error = None;
        }
        compat::reset_api_providers();
        pi_ai::oauth::reset_oauth_providers();
        self.load_models()?;
        // Frozen393 walks live Map entries; modifiers can insert/delete slots.
        let mut cursor = None;
        loop {
            let next = lock(&self.state).registered.next_after(cursor);
            let Some((slot, provider, config)) = next else {
                break;
            };
            cursor = Some(slot);
            self.apply_provider_config(&provider, &config)?;
        }
        self.rebuild_pools();
        Ok(())
    }
    pub fn get_error(&self) -> Option<JsString> {
        let state = lock(&self.state);
        let errors: Vec<_> = [state.error.as_ref(), state.pool_error.as_ref()]
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        (!errors.is_empty()).then(|| JsString::join(errors, "\n"))
    }
    pub fn get_all(&self) -> Vec<Model> {
        lock(&self.state).models.clone()
    }
    pub fn is_provider_disabled(&self, provider: &str) -> bool {
        lock(&self.state).disabled_providers.contains(provider)
    }
    pub fn is_model_disabled(&self, provider: &str, id: &str) -> bool {
        let state = lock(&self.state);
        is_model_disabled_in(&state.disabled_models, provider, id)
    }
    pub fn has_disabled_model_id(&self, id: &str) -> bool {
        let state = lock(&self.state);
        if state.disabled_models.is_empty() {
            return false;
        }
        let id = id.to_lowercase();
        state.catalog_models.iter().any(|model| {
            model.id.to_lowercase() == id && is_model_disabled_in(&state.disabled_models, &model.provider, &model.id)
        })
    }
    pub fn get_available(&self) -> Result<Vec<Model>, pi_js_compat::node_error::NativeNodeError> {
        let mut available = Vec::new();
        for model in self.get_all() {
            if self.has_configured_auth(&model)? {
                available.push(model);
            }
        }
        Ok(available)
    }
    pub fn find(&self, provider: impl Into<JsString>, id: impl Into<JsString>) -> Option<Model> {
        let (provider, id) = (provider.into(), id.into());
        lock(&self.state)
            .models
            .iter()
            .find(|model| provider == model.provider.as_str() && id == model.id.as_str())
            .cloned()
    }
    pub fn has_configured_auth(&self, model: &Model) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
        if model.provider == "pool" {
            return self.model_pools.has_configured_auth(model);
        }
        Self::has_configured_auth_from_state(&self.auth_storage, &self.state, model)
    }
    fn has_configured_auth_from_state(
        auth_storage: &AuthStorage,
        state: &Arc<Mutex<RegistryState>>,
        model: &Model,
    ) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
        let state = lock(state);
        if state.disabled_providers.contains(&model.provider)
            || is_model_disabled_in(&state.disabled_models, &model.provider, &model.id)
        {
            return Ok(false);
        }
        Ok(auth_storage.has_auth(&model.provider)?
            || has_stored_login(auth_storage, &state, &model.provider)?
            || state
                .provider_requests
                .get(&model.provider)
                .and_then(|config| config.api_key.as_ref())
                .is_some_and(|key| is_config_value_configured(key, None)))
    }
    /// The ID to log in for `provider`: its first declared login provider, else itself.
    pub fn login_provider_id(&self, provider: &str) -> String {
        lock(&self.state)
            .registered
            .get(provider)
            .and_then(|config| config.login_providers.as_ref()?.first().cloned())
            .unwrap_or_else(|| provider.to_owned())
    }
    pub fn stream_pool(
        &self,
        model: Model,
        context: Context,
        options: Option<SimpleStreamOptions>,
        stream_member: PoolMemberStream,
    ) -> AssistantMessageEventStream {
        self.model_pools.stream(model, context, options, Some(stream_member))
    }
    pub fn is_message_from_model(&self, message: &pi_ai::types::AssistantMessage, selected_model: &Model) -> bool {
        if message.provider == selected_model.provider && message.model == selected_model.id {
            return true;
        }
        self.model_pools
            .get_members(selected_model)
            .iter()
            .any(|member| member.provider == message.provider && member.id == message.model)
    }
    /// Member providers of a pool model in configured order, without repeats; empty for other models.
    pub fn pool_member_providers(&self, model: &Model) -> Vec<String> {
        let members = self.model_pools.get_members(model);
        let mut seen = std::collections::HashSet::new();
        members
            .iter()
            .filter(|member| seen.insert(member.provider.as_str()))
            .map(|member| member.provider.clone())
            .collect()
    }
    pub fn is_using_oauth(&self, model: &Model) -> bool {
        self.auth_storage
            .get(model.provider.as_str())
            .and_then(|credential| credential.get("type").cloned())
            .as_ref()
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "oauth")
    }
    pub fn get_provider_auth_status(&self, provider: &str) -> AuthStatus {
        let status = self.auth_storage.get_auth_status(provider);
        if status.source.is_some() {
            return status;
        }
        let key = lock(&self.state)
            .provider_requests
            .get(provider)
            .and_then(|config| config.api_key.clone());
        let Some(key) = key.filter(|key| !key.is_empty()) else {
            return status;
        };
        if is_command_config_value(&key) {
            return AuthStatus {
                configured: true,
                source: Some("models_json_command".into()),
                label: None,
            };
        }
        let names = get_config_value_env_var_names(&key);
        if names.is_empty() {
            return AuthStatus {
                configured: true,
                source: Some("models_json_key".into()),
                label: None,
            };
        }
        if is_config_value_configured(&key, None) {
            AuthStatus {
                configured: true,
                source: Some("environment".into()),
                label: Some(names.join(", ").into()),
            }
        } else {
            AuthStatus {
                configured: false,
                source: None,
                label: None,
            }
        }
    }
    pub fn get_provider_display_name(&self, provider: &str) -> JsString {
        if let Some(config) = lock(&self.state).registered.get(provider) {
            if let Some(name) = &config.name {
                return name.clone();
            }
            if let Some(oauth) = &config.oauth {
                return oauth.name.as_str().into();
            }
        }
        if let Some(oauth) = self
            .auth_storage
            .get_oauth_providers()
            .iter()
            .find(|oauth| oauth.id() == provider)
        {
            return oauth.name().into();
        }
        crate::core::provider_display_names::built_in_provider_display_name(provider)
            .unwrap_or(provider)
            .into()
    }
}

fn has_stored_login(
    auth_storage: &AuthStorage,
    state: &RegistryState,
    provider: &str,
) -> Result<bool, pi_js_compat::node_error::NativeNodeError> {
    let logins = state
        .registered
        .get(provider)
        .and_then(|config| config.login_providers.as_deref())
        .unwrap_or_default();
    for login in logins {
        if auth_storage.has_auth(login)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn oauth_credential(storage: &AuthStorage, provider: &str) -> Option<OAuthCredentials> {
    let value = storage.get(provider)?;
    if value.get("type")?.as_string()? != "oauth" {
        return None;
    }
    OAuthCredentials::from_js_value(&value).ok()
}

#[cfg(all(test, unix))]
mod command_auth_tests {
    use std::time::{Duration, Instant};

    use super::{AuthStorage, JsString, JsValue, ModelRegistry, ResolvedRequestAuth};

    #[tokio::test]
    async fn request_auth_resolves_large_command_api_key_without_waiting_for_timeout() {
        const TOKEN_BLOCK: &str = "0123456789abcdef";
        const TOKEN_REPETITIONS: usize = 4096;
        let command = format!(
            "!printf ' \\t'; awk 'BEGIN {{ for (i = 0; i < {TOKEN_REPETITIONS}; i++) \
             printf \"{TOKEN_BLOCK}\" }}'; printf '\\r\\n'; printf '%131072s' '' >&2"
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("models.json");
        let config = serde_json::json!({"providers":{"large-key-fixture":{
            "api":"openai-completions",
            "baseUrl":"https://fixture.invalid",
            "apiKey":command,
            "models":[{"id":"model"}]
        }}});
        std::fs::write(&path, config.to_string()).unwrap();
        let registry = ModelRegistry::create(
            AuthStorage::in_memory([] as [(&str, JsValue); 0]),
            Some(path.to_str().unwrap().into()),
        )
        .unwrap();
        let model = registry.find("large-key-fixture", "model").unwrap();

        let started = Instant::now();
        let auth = registry.get_api_key_and_headers(&model).await.unwrap();
        let elapsed = started.elapsed();
        let api_key = match auth {
            ResolvedRequestAuth::Ok { api_key, .. } => api_key.expect("request API key"),
            ResolvedRequestAuth::Err { error } => {
                panic!("request auth failed after {elapsed:?}: {}", error.to_utf8_lossy())
            }
        };
        assert_eq!(api_key, JsString::from(TOKEN_BLOCK.repeat(TOKEN_REPETITIONS)));
        assert!(elapsed < Duration::from_secs(5), "request auth took {elapsed:?}");
    }
}
