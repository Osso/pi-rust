//! Claude subscription logins for claude-bridge, stored in pi's auth.json.
//!
//! Each account has one OAuth entry, `claude-bridge:<account>`; without
//! `provider.accountProfiles` the single account is `default`. Pi owns renewal:
//! entries refresh through the Anthropic OAuth flow under the auth.json lock, and
//! every Claude Code process receives a current access token through
//! `CLAUDE_CODE_OAUTH_TOKEN`. Claude Code credential files are never read.
use crate::core::auth_storage::{AuthStorage, GetApiKeyOptions};
use pi_ai::auth::AuthError;
use pi_ai::oauth::{OAuthCredentials, OAuthLoginCallbacks, OAuthProviderInterface};
use pi_ai::request::BoxFuture;
use pi_js_compat::{callback_error::CallbackError, js_json::JsString};
use std::sync::Arc;

/// Account name used when no account profiles are configured.
pub const DEFAULT_ACCOUNT: &str = "default";

/// Stored expiry is moved this far ahead of the server expiry, so a token handed
/// to a Claude Code process stays valid for at least this long. A process cannot
/// renew the token it was given.
pub const REFRESH_AHEAD_MS: f64 = 60.0 * 60.0 * 1000.0;

/// Accounts configured in the user's agent directory, independent of any project.
pub fn configured_accounts(agent_dir: &std::path::Path) -> Result<Vec<String>, CallbackError> {
    let config = super::config::read_config(&agent_dir.join("claude-bridge.json"));
    let empty = pi_js_compat::js_json::JsValue::Null;
    let provider = config.get("provider").unwrap_or(&empty);
    let names = super::account_profiles::configured_names(provider)?;
    Ok(names.map_or_else(
        || vec![DEFAULT_ACCOUNT.to_owned()],
        |names| names.into_iter().map(|name| name.to_utf8_lossy()).collect(),
    ))
}

/// The auth.json key holding `account`'s login.
pub fn auth_key(account: &str) -> String {
    format!("claude-bridge:{account}")
}

/// Outcome of resolving an account's access token.
#[derive(Debug, Clone, PartialEq)]
pub enum AccessToken {
    Ready(JsString),
    /// No login is stored, or its renewal failed; the account needs a new login.
    LoginRequired(JsString),
}

#[derive(Clone)]
pub struct Credentials {
    storage: Arc<AuthStorage>,
}

impl Credentials {
    /// Uses pi's auth.json at its configured location.
    pub fn from_auth_file() -> Result<Self, CallbackError> {
        AuthStorage::create(None)
            .map(Self::new)
            .map_err(|error| CallbackError::new(format!("claude-bridge: cannot open auth.json: {error}")))
    }

    pub fn new(storage: AuthStorage) -> Self {
        Self {
            storage: Arc::new(storage),
        }
    }

    pub fn storage(&self) -> &AuthStorage {
        &self.storage
    }

    /// A current access token for `account`, renewing an expired login first.
    pub async fn access_token(&self, account: &str) -> Result<AccessToken, CallbackError> {
        let key = auth_key(account);
        register_oauth_provider(account);
        self.storage.reload();
        if self.storage.get(&key).is_none() {
            return Ok(AccessToken::LoginRequired(login_required_message(account, None)));
        }
        let options = GetApiKeyOptions {
            include_fallback: false,
            throw_on_refresh_failure: true,
        };
        match self.storage.get_api_key(&key, options).await {
            Ok(Some(token)) if !token.trim().is_empty() => Ok(AccessToken::Ready(token)),
            Ok(_) => Ok(AccessToken::LoginRequired(login_required_message(account, None))),
            Err(error) => Ok(AccessToken::LoginRequired(login_required_message(
                account,
                Some(error.message()),
            ))),
        }
    }

    /// Runs the Claude subscription OAuth login and stores the result for `account`.
    pub async fn login(&self, account: &str, callbacks: Arc<dyn OAuthLoginCallbacks>) -> Result<(), CallbackError> {
        register_oauth_provider(account);
        self.storage
            .login(&auth_key(account), callbacks)
            .await
            .map_err(|error| CallbackError::new(error.message().clone()))
    }
}

pub fn login_required_message(account: &str, cause: Option<&JsString>) -> JsString {
    let mut message = format!(
        "Claude subscription login required for claude-bridge account {account}: log in from the Logins page in pi-desktop or with /login in pi"
    );
    if let Some(cause) = cause {
        message.push_str(&format!(" ({})", cause.to_utf8_lossy()));
    }
    message.into()
}

/// Login provider (`claude-bridge:<account>`) for a message built by
/// [`login_required_message`], if any. Kept beside the builder so the
/// extraction cannot drift from the emitted text.
pub fn login_required_provider(message: &JsString) -> Option<String> {
    let text = message.to_utf8().ok()?;
    let rest = text.strip_prefix("Claude subscription login required for claude-bridge account ")?;
    let account = rest
        .split_once(": log in from the Logins page in pi-desktop or with /login in pi")?
        .0;
    (!account.is_empty()).then(|| auth_key(account))
}

/// Registers the OAuth flow AuthStorage uses to log in and renew `account`.
/// Registration is global and reset by model-registry refreshes, so callers
/// register immediately before each use.
pub fn register_oauth_provider(account: &str) {
    pi_ai::oauth::register_oauth_provider(oauth_provider(account));
}

pub(super) fn oauth_provider(account: &str) -> Arc<dyn pi_ai::oauth::OAuthProviderInterface> {
    Arc::new(BridgeOAuth {
        id: auth_key(account),
        name: format!("Claude subscription (claude-bridge {account})"),
    })
}

struct BridgeOAuth {
    id: String,
    name: String,
}

impl OAuthProviderInterface for BridgeOAuth {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn uses_callback_server(&self) -> Option<bool> {
        Some(true)
    }

    fn login(
        &self,
        callbacks: Arc<dyn OAuthLoginCallbacks>,
    ) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async move { pi_ai::oauth::login_anthropic(callbacks).await.map(renew_early) })
    }

    fn refresh_token(&self, credentials: OAuthCredentials) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async move {
            pi_ai::oauth::refresh_anthropic_token(&credentials.refresh)
                .await
                .map(renew_early)
        })
    }

    fn get_api_key(&self, credentials: &OAuthCredentials) -> Result<JsString, CallbackError> {
        Ok(credentials.access.clone())
    }
}

fn renew_early(mut credentials: OAuthCredentials) -> OAuthCredentials {
    credentials.expires -= REFRESH_AHEAD_MS;
    credentials
}

#[cfg(test)]
pub(super) fn test_credentials(names: &[&str]) -> Credentials {
    Credentials::new(AuthStorage::in_memory(
        names
            .iter()
            .map(|name| (auth_key(name), test_login(name, 4_000_000_000_000.0))),
    ))
}

#[cfg(test)]
pub(super) fn test_login(token: &str, expires: f64) -> pi_js_compat::js_json::JsValue {
    pi_js_compat::js_json::to_value(
        &serde_json::json!({"type":"oauth", "refresh":"fixture-refresh", "access":token, "expires":expires}),
    )
    .unwrap()
}
