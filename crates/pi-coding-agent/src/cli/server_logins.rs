//! Machine-wide subscription login commands, independent of session workers.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_ai::oauth::{self, OAuthAuthInfo, OAuthDeviceCodeInfo, OAuthLoginCallbacks, OAuthPrompt, OAuthSelectPrompt};
use pi_ai::request::{BoxFuture, CallbackError};
use pi_coding_agent_extensions::native_user_extensions::claude_bridge::credentials as bridge;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};
use tokio::task::JoinHandle;

use super::server_command::CommandContext;
use crate::core::auth_storage::AuthStorage;
use crate::core::extensions::loader::is_extension_factory_disabled;
use crate::core::model_registry::ModelRegistry;
use crate::core::resource_loader::CLAUDE_BRIDGE_EXTENSION_PATH;
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};

const LOGIN_LIFETIME: Duration = Duration::from_secs(600);
type LoginResult = Result<JsValue, JsString>;

#[derive(Default)]
pub struct PendingLogins {
    flows: Arc<AsyncMutex<HashMap<String, PendingLogin>>>,
}

struct PendingLogin {
    provider: String,
    code: Option<oneshot::Sender<JsString>>,
    result: watch::Receiver<Option<LoginResult>>,
    task: JoinHandle<()>,
}

impl PendingLogin {
    async fn cancel(mut self) {
        self.task.abort();
        // Wait for the old flow to release the provider's callback listener before starting again.
        let _ = (&mut self.task).await;
    }
}

impl Drop for PendingLogin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct LoginCallbacks {
    login_id: String,
    start: Mutex<Option<oneshot::Sender<JsValue>>>,
    code: Mutex<Option<oneshot::Receiver<JsString>>>,
}

impl LoginCallbacks {
    fn present(&self, data: JsValue) {
        if let Some(start) = self.start.lock().expect("login start lock").take() {
            let _ = start.send(data);
        }
    }
}

impl OAuthLoginCallbacks for LoginCallbacks {
    fn on_auth(&self, info: OAuthAuthInfo) -> Result<(), CallbackError> {
        self.present(
            pi_js_compat::js_json!({"loginId": self.login_id, "url": info.url, "instructions": info.instructions}),
        );
        Ok(())
    }

    fn on_device_code(&self, info: OAuthDeviceCodeInfo) -> Result<(), CallbackError> {
        self.present(pi_js_compat::js_json!({"loginId": self.login_id, "userCode": info.user_code, "verificationUri": info.verification_uri}));
        Ok(())
    }

    fn on_prompt(&self, prompt: OAuthPrompt) -> BoxFuture<'_, Result<JsString, CallbackError>> {
        Box::pin(async move {
            Err(CallbackError::new(format!(
                "Unsupported login prompt: {}",
                prompt.message.to_utf8_lossy()
            )))
        })
    }

    fn on_manual_code_input(&self) -> Option<BoxFuture<'_, Result<JsString, CallbackError>>> {
        let code = self.code.lock().expect("login code lock").take()?;
        Some(Box::pin(async move {
            code.await.map_err(|_| CallbackError::new("Login cancelled"))
        }))
    }

    fn on_select(&self, prompt: OAuthSelectPrompt) -> BoxFuture<'_, Result<Option<JsString>, CallbackError>> {
        Box::pin(async move { Ok(prompt.options.into_iter().next().map(|option| option.id)) })
    }
}

type LoginProviders = Vec<Arc<dyn oauth::OAuthProviderInterface>>;

fn load_login_providers(storage: &AuthStorage) -> Result<LoginProviders, JsString> {
    let agent_dir = crate::config::get_agent_dir().map_err(error_text)?;
    let settings = SettingsManager::create(
        &agent_dir,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(error_text)?;
    if let Some(error) = settings.global_settings_load_error() {
        return Err(error.clone());
    }
    let registry = ModelRegistry::create(storage.clone(), None).map_err(error_text)?;
    let disabled = |id: &str| registry.is_provider_disabled(id);
    let mut providers = Vec::new();
    let bridge_disabled = disabled("claude-bridge")
        || is_extension_factory_disabled(
            &settings.get_disabled_extensions(),
            &CLAUDE_BRIDGE_EXTENSION_PATH.into(),
        );
    if !bridge_disabled {
        let path = encode_node_utf8(&agent_dir);
        for account in bridge::configured_accounts(Path::new(&path)).map_err(error_text)? {
            bridge::register_oauth_provider(&account);
            let id = bridge::auth_key(&account);
            providers.push(oauth::get_oauth_provider(&id).expect("registered bridge account"));
        }
    }
    providers.extend(
        oauth::get_oauth_providers()
            .into_iter()
            .filter(|provider| !provider.id().starts_with("claude-bridge:") && !disabled(provider.id())),
    );
    Ok(providers)
}

fn error_text(error: impl std::fmt::Display) -> JsString {
    error.to_string().into()
}

fn status(storage: &AuthStorage, id: &str) -> (bool, JsValue) {
    let credential = storage.get(id);
    match credential.as_ref().filter(|cred| {
        cred.get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|tag| tag == "oauth")
    }) {
        Some(cred) => (
            true,
            cred.get("expires")
                .filter(|value| matches!(value, JsValue::Number(_)))
                .cloned()
                .unwrap_or(JsValue::Null),
        ),
        None => (false, JsValue::Null),
    }
}

fn frame_string(context: &CommandContext<'_>, key: &str) -> Option<String> {
    context
        .frame
        .get(key)
        .and_then(JsValue::as_string)
        .and_then(|value| value.to_utf8().ok())
}

pub(super) async fn dispatch(command: &str, context: &CommandContext<'_>) -> Result<(), JsString> {
    let pending = &context.state.logins;
    match command {
        "finish_login" => return pending.finish(context).await,
        "cancel_login" => {
            if let Some(id) = frame_string(context, "loginId")
                && let Some(flow) = pending.flows.lock().await.remove(&id)
            {
                flow.cancel().await;
            }
            context.respond(pi_js_compat::js_json!({}));
            return Ok(());
        }
        _ => {}
    }
    let (storage, providers) = tokio::task::spawn_blocking(load_login_configuration)
        .await
        .map_err(error_text)??;
    if command == "list_logins" {
        context.respond(list_login_status(&storage, &providers));
        return Ok(());
    }
    let Some(id) = frame_string(context, "provider").filter(|id| providers.iter().any(|provider| provider.id() == id))
    else {
        context.fail("unknown_login", "Unknown login provider");
        return Ok(());
    };
    if command == "logout" {
        pending.cancel_provider(&id).await;
        let provider_id = id.clone();
        tokio::task::spawn_blocking(move || storage.remove(provider_id.as_str()))
            .await
            .map_err(error_text)?
            .map_err(error_text)?;
        context.respond(pi_js_compat::js_json!({"id": id, "loggedIn": false}));
    } else {
        pending.start(context, storage, id).await?;
    }
    Ok(())
}

fn load_login_configuration() -> Result<(AuthStorage, LoginProviders), JsString> {
    let storage = AuthStorage::create(None).map_err(error_text)?;
    if let Some(error) = storage.drain_errors().first() {
        return Err(error_text(error));
    }
    let providers = load_login_providers(&storage)?;
    Ok((storage, providers))
}

fn list_login_status(storage: &AuthStorage, providers: &LoginProviders) -> JsValue {
    let logins: Vec<_> = providers.iter().map(|provider| {
        let (logged_in, expires) = status(storage, provider.id());
        pi_js_compat::js_json!({"id": provider.id(), "name": provider.name(), "loggedIn": logged_in, "expires": expires})
    }).collect();
    pi_js_compat::js_json!({"logins": logins})
}

/// Runs the provider's login flow and publishes its final status or error.
fn spawn_login(
    storage: AuthStorage,
    provider: String,
    callbacks: Arc<LoginCallbacks>,
    result_tx: watch::Sender<Option<LoginResult>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let result = storage
            .login(&provider, callbacks)
            .await
            .map(|()| {
                let (logged_in, expires) = status(&storage, &provider);
                pi_js_compat::js_json!({"id": provider, "loggedIn": logged_in, "expires": expires})
            })
            .map_err(error_text);
        result_tx.send_replace(Some(result));
    })
}

impl PendingLogins {
    async fn cancel_provider(&self, provider: &str) {
        let mut flows = self.flows.lock().await;
        Self::cancel_provider_locked(&mut flows, provider).await;
    }

    async fn cancel_provider_locked(flows: &mut HashMap<String, PendingLogin>, provider: &str) {
        let prior = flows
            .iter()
            .find_map(|(id, flow)| (flow.provider == provider).then(|| id.clone()));
        if let Some(prior) = prior.and_then(|id| flows.remove(&id)) {
            prior.cancel().await;
        }
    }

    async fn start(
        &self,
        context: &CommandContext<'_>,
        storage: AuthStorage,
        provider: String,
    ) -> Result<(), JsString> {
        let login_id = pi_ai::utils::random_uuid::random_uuid().map_err(error_text)?;
        let (start_tx, start_rx) = oneshot::channel();
        let (code_tx, code_rx) = oneshot::channel();
        let (result_tx, result_rx) = watch::channel(None);
        let callbacks = Arc::new(LoginCallbacks {
            login_id: login_id.clone(),
            start: Mutex::new(Some(start_tx)),
            code: Mutex::new(Some(code_rx)),
        });
        {
            let mut flows = self.flows.lock().await;
            Self::cancel_provider_locked(&mut flows, &provider).await;
            let task = spawn_login(storage, provider.clone(), callbacks, result_tx);
            flows.insert(
                login_id.clone(),
                PendingLogin {
                    provider,
                    code: Some(code_tx),
                    result: result_rx.clone(),
                    task,
                },
            );
        }
        self.expire_after_lifetime(login_id.clone());
        match start_rx.await {
            Ok(data) => context.respond(data),
            Err(_) => {
                let message = match wait_for_result(result_rx).await {
                    Some(Err(error)) => error,
                    _ => "Login ended without presenting an authorization URL or device code".into(),
                };
                self.flows.lock().await.remove(&login_id);
                context.fail("login_failed", message);
            }
        }
        Ok(())
    }

    /// Forgets the flow `LOGIN_LIFETIME` after it started, whether or not it finished.
    fn expire_after_lifetime(&self, login_id: String) {
        let weak_flows = Arc::downgrade(&self.flows);
        tokio::spawn(async move {
            tokio::time::sleep(LOGIN_LIFETIME).await;
            if let Some(flows) = weak_flows.upgrade() {
                flows.lock().await.remove(&login_id);
            }
        });
    }

    async fn finish(&self, context: &CommandContext<'_>) -> Result<(), JsString> {
        let login_id = frame_string(context, "loginId").unwrap_or_default();
        let result = {
            let mut flows = self.flows.lock().await;
            flows.get_mut(&login_id).map(|flow| {
                if let Some(sender) = flow.code.take() {
                    let code = context
                        .frame
                        .get("code")
                        .and_then(JsValue::as_string)
                        .cloned()
                        .unwrap_or_default();
                    let _ = sender.send(code);
                }
                flow.result.clone()
            })
        };
        let Some(result) = result else {
            context.fail("unknown_login", "Unknown or expired login");
            return Ok(());
        };
        let outcome = wait_for_result(result).await;
        self.flows.lock().await.remove(&login_id);
        match outcome {
            Some(Ok(data)) => context.respond(data),
            Some(Err(error)) => context.fail("login_failed", error),
            None => context.fail("unknown_login", "Unknown or expired login"),
        }
        Ok(())
    }
}

async fn wait_for_result(mut receiver: watch::Receiver<Option<LoginResult>>) -> Option<LoginResult> {
    loop {
        if let Some(result) = receiver.borrow_and_update().clone() {
            return Some(result);
        }
        receiver.changed().await.ok()?;
    }
}
