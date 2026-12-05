//! Frozen auth/types.ts:8–182: current store, model input and optional login contract.
use std::sync::Arc;

use pi_ai::auth::{
    ApiKeyAuth, ApiKeyResolveInput, AuthError, AuthModel, AuthResult, Credential, CredentialModifier, CredentialStore,
    ModelAuth, env_api_key_auth,
};
use pi_ai::request::BoxFuture;
use pi_js_compat::js_json::JsString;

struct FrozenStore;
impl CredentialStore for FrozenStore {
    fn read(&self, _id: &str) -> BoxFuture<'_, Result<Option<Credential>, AuthError>> {
        Box::pin(async { Ok(None) })
    }
    fn modify(&self, _id: &str, modifier: CredentialModifier) -> BoxFuture<'_, Result<Option<Credential>, AuthError>> {
        Box::pin(async move { modifier(None).await })
    }
    fn delete(&self, _id: &str) -> BoxFuture<'_, Result<(), AuthError>> {
        Box::pin(async { Ok(()) })
    }
}

struct ModelOnlyAuth;
impl ApiKeyAuth for ModelOnlyAuth {
    fn name(&self) -> JsString {
        JsString::from_utf16(vec![0x61, 0xd800])
    }
    fn resolve(&self, input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
        Box::pin(async move {
            let provider = match input.model {
                AuthModel::Chat(model) => model.provider,
                AuthModel::Images(model) => model.provider,
            };
            Ok(Some(AuthResult {
                auth: ModelAuth {
                    api_key: Some(provider.into()),
                    ..Default::default()
                },
                env: None,
                source: None,
            }))
        })
    }
}

#[tokio::test]
async fn store_has_only_frozen_read_modify_delete_operations() {
    let store: Arc<dyn CredentialStore> = Arc::new(FrozenStore);
    assert_eq!(store.read("p").await.unwrap(), None);
    assert_eq!(
        store
            .modify("p", Arc::new(|current| Box::pin(async move { Ok(current) })))
            .await
            .unwrap(),
        None
    );
    store.delete("p").await.unwrap();
}

#[test]
fn human_auth_names_and_optional_login_preserve_frozen_shape() {
    let expected = JsString::from_utf16(vec![0x61, 0xd800]);
    let ambient: Arc<dyn ApiKeyAuth> = Arc::new(ModelOnlyAuth);
    assert_eq!(ambient.name(), expected);
    assert!(ambient.login().is_none());
    let standard = env_api_key_auth(expected.clone(), &["KEY"]);
    assert_eq!(standard.name(), expected);
    assert!(standard.login().is_some());
}

use pi_ai::auth::{AuthContext, AuthEvent, AuthInteraction, AuthPrompt, OAuthAuth};
use pi_ai::request::CallbackError;
use pi_js_compat::abort::{AbortReason, AbortSignal};
use pi_js_compat::{js_json, js_json::JsValue};
use std::sync::Mutex;

struct RejectingCallbacks {
    operation: &'static str,
    reason: AbortReason,
    calls: Mutex<Vec<JsString>>,
}
impl RejectingCallbacks {
    fn reject(&self, call: JsString) -> AuthError {
        self.calls.lock().unwrap().push(call);
        AuthError::from(CallbackError::from_rejection(self.reason.clone()))
    }
}
impl AuthContext for RejectingCallbacks {
    fn env(&self, name: &str) -> BoxFuture<'_, Result<Option<JsString>, AuthError>> {
        let call = format!("env:{name}").into();
        Box::pin(async move {
            if self.operation == "env" {
                return Err(self.reject(call));
            }
            self.calls.lock().unwrap().push(call);
            Ok(None)
        })
    }
    fn file_exists(&self, path: &JsString) -> BoxFuture<'_, Result<bool, AuthError>> {
        let call = pi_js_compat::js_format!("file:{}", path);
        Box::pin(async move { Err(self.reject(call)) })
    }
}
impl AuthInteraction for RejectingCallbacks {
    fn signal(&self) -> AbortSignal {
        AbortSignal::default()
    }
    fn prompt(&self, prompt: AuthPrompt) -> BoxFuture<'_, Result<JsString, CallbackError>> {
        if self.operation == "notify_codex_leak"
            && let pi_ai::auth::AuthPromptKind::Select { options, .. } = prompt.kind
        {
            self.calls.lock().unwrap().push("select".into());
            let method = options[0].id.clone();
            return Box::pin(async move { Ok(method) });
        }
        self.calls.lock().unwrap().push("prompt".into());
        Box::pin(async {
            Err(CallbackError::from_rejection(AbortReason::Value(JsValue::String(
                "prompt reached".into(),
            ))))
        })
    }
    fn notify(&self, event: AuthEvent) -> Result<(), CallbackError> {
        let tag = match event {
            AuthEvent::AuthUrl { .. } => "auth_url",
            AuthEvent::DeviceCode { .. } => "device_code",
            AuthEvent::Progress { .. } => "progress",
        };
        Err(self.reject(tag.into()).into_callback())
    }
}

fn codex_listener_open() -> bool {
    match std::net::TcpListener::bind(("127.0.0.1", 1455)) {
        Ok(listener) => {
            drop(listener);
            false
        }
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => true,
        Err(error) => panic!("cannot probe Codex listener: {error}"),
    }
}

#[test]
fn codex_listener_leak_probe_child() {
    let Some(path) = std::env::var_os("PI_AUTH_CODEX_LEAK_RESULT") else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let snapshot = runtime.block_on(async {
        let callbacks = Arc::new(RejectingCallbacks {
            operation: "notify_codex_leak",
            reason: AbortReason::Value(JsValue::Bool(false)),
            calls: Mutex::new(Vec::new()),
        });
        let error = pi_ai::auth::oauth::openai_codex::OpenAICodexOAuth::new()
            .login(callbacks.clone()).await.unwrap_err();
        tokio::task::yield_now().await;
        js_json!({"ok":false,"thrown":error.thrown_value().value(),"calls":callbacks.calls.lock().unwrap().clone(),"listenerOpen":codex_listener_open()})
    });
    std::fs::write(path, js_json::stringify_lossless(&snapshot)).unwrap();
    // Dropping this isolated runtime closes the deliberately leaked source-bug listener.
}
