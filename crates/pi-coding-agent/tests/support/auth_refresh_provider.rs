use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pi_ai::auth::AuthError;
use pi_ai::oauth::{OAuthCredentials, OAuthLoginCallbacks, OAuthProviderInterface, register_oauth_provider};
use pi_ai::request::{BoxFuture, CallbackError};
use pi_js_compat::js_json::JsString;
use tokio::sync::Notify;

pub const PROVIDER_ID: &str = "refresh-settled-fixture";

pub fn register_delayed_refresh_provider(started: Arc<Notify>, release: Arc<Notify>) {
    register_oauth_provider(Arc::new(DelayedRefreshProvider { started, release }));
}

struct DelayedRefreshProvider {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl OAuthProviderInterface for DelayedRefreshProvider {
    fn id(&self) -> &str {
        PROVIDER_ID
    }

    fn name(&self) -> &str {
        "Delayed refresh fixture"
    }

    fn login(&self, _: Arc<dyn OAuthLoginCallbacks>) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async { Err(AuthError::failed("login is not used by refresh settlement tests")) })
    }

    fn refresh_token(&self, _: OAuthCredentials) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        let started = self.started.clone();
        let release = self.release.clone();
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(OAuthCredentials::new(
                "rotated-refresh",
                "rotated-access",
                4_000_000_000_000.0,
            ))
        })
    }

    fn get_api_key(&self, credentials: &OAuthCredentials) -> Result<JsString, CallbackError> {
        Ok(credentials.access.clone())
    }
}

pub const SNAPSHOT_PROVIDER_ID: &str = "refresh-settled-snapshot-fixture";

pub fn register_snapshot_refresh_provider(started: [Arc<Notify>; 2], release: [Arc<Notify>; 2]) {
    register_oauth_provider(Arc::new(SnapshotRefreshProvider {
        started,
        release,
        calls: AtomicUsize::new(0),
    }));
}

struct SnapshotRefreshProvider {
    started: [Arc<Notify>; 2],
    release: [Arc<Notify>; 2],
    calls: AtomicUsize,
}

impl OAuthProviderInterface for SnapshotRefreshProvider {
    fn id(&self) -> &str {
        SNAPSHOT_PROVIDER_ID
    }

    fn name(&self) -> &str {
        "Snapshot refresh fixture"
    }

    fn login(&self, _: Arc<dyn OAuthLoginCallbacks>) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async { Err(AuthError::failed("login is not used by refresh settlement tests")) })
    }

    fn refresh_token(&self, _: OAuthCredentials) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let gate = match call {
            0 => Some((
                self.started[0].clone(),
                self.release[0].clone(),
                "refresh-one",
                "access-one",
            )),
            1 => Some((
                self.started[1].clone(),
                self.release[1].clone(),
                "refresh-two",
                "access-two",
            )),
            _ => None,
        };
        let Some((started, release, refresh, access)) = gate else {
            return Box::pin(async { Err(AuthError::failed("unexpected extra refresh")) });
        };
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            Ok(OAuthCredentials::new(refresh, access, 4_000_000_000_000.0))
        })
    }

    fn get_api_key(&self, credentials: &OAuthCredentials) -> Result<JsString, CallbackError> {
        Ok(credentials.access.clone())
    }
}
