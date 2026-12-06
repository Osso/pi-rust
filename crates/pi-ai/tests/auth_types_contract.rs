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

#[tokio::test]
async fn context_and_notify_preserve_rejection_reasons() {
    let reasons = [
        JsValue::Null,
        JsValue::Bool(false),
        JsValue::Number(0.0),
        JsValue::String("".into()),
        JsValue::String(JsString::from_utf16(vec![0xd800, 0x78])),
        js_json!({"message":"plain","nested":[false,3]}),
    ];
    let controller = pi_js_compat::abort::AbortController::new();
    controller.abort(None);
    let default_abort = controller.signal().reason().unwrap();
    assert_eq!(
        default_abort.value(),
        js_json!({"name":"AbortError","message":"This operation was aborted","code":20})
    );
    let cases: Vec<_> = reasons
        .into_iter()
        .map(AbortReason::Value)
        .chain(std::iter::once(default_abort))
        .collect();
    for (operation, expected_calls) in [
        ("env", vec!["env:ANTHROPIC_OAUTH_TOKEN"]),
        (
            "file",
            vec![
                "env:GOOGLE_CLOUD_API_KEY",
                "env:GOOGLE_APPLICATION_CREDENTIALS",
                "file:~/.config/gcloud/application_default_credentials.json",
            ],
        ),
        ("notify", vec!["auth_url"]),
    ] {
        for reason in &cases {
            let callbacks = Arc::new(RejectingCallbacks {
                operation,
                reason: reason.clone(),
                calls: Mutex::new(Vec::new()),
            });
            let result = if operation == "notify" {
                pi_ai::auth::oauth::anthropic::AnthropicOAuth::new()
                    .login(callbacks.clone())
                    .await
                    .map(|_| ())
            } else {
                let provider = if operation == "env" {
                    pi_ai::providers::anthropic::anthropic_provider()
                } else {
                    pi_ai::providers::google_vertex::google_vertex_provider()
                };
                let model = provider.get_models().unwrap().into_iter().next().unwrap();
                provider
                    .auth()
                    .api_key
                    .as_ref()
                    .unwrap()
                    .resolve(ApiKeyResolveInput {
                        model: AuthModel::Chat(model),
                        ctx: callbacks.clone(),
                        credential: None,
                    })
                    .await
                    .map(|_| ())
            };
            assert_eq!(&result.unwrap_err().thrown_value(), reason);
            assert_eq!(*callbacks.calls.lock().unwrap(), expected_calls);
            tokio::task::yield_now().await;
        }
    }
}

#[test]
fn codex_auth_url_rejection_leaves_listener_until_process_exit() {
    assert!(
        !codex_listener_open(),
        "fixture requires the OAuth callback port to be available"
    );
    let directory = std::env::temp_dir().join(format!(
        "auth-codex-listener-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&directory).unwrap();
    let result = directory.join("result.json");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "codex_listener_leak_probe_child", "--nocapture"])
        .env("PI_AUTH_CODEX_LEAK_RESULT", &result)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let actual = pi_js_compat::js_json::parse_lossless(std::fs::read_to_string(result).unwrap()).unwrap();
    assert_eq!(
        actual,
        js_json!({"ok":false,"thrown":false,"calls":["select","auth_url"],"listenerOpen":true})
    );
    assert!(!codex_listener_open());
    std::fs::remove_dir_all(directory).unwrap();
}

struct CancelManualInput {
    outer: AbortSignal,
    started: Mutex<Option<tokio::sync::oneshot::Sender<AbortSignal>>>,
}

impl AuthInteraction for CancelManualInput {
    fn signal(&self) -> AbortSignal {
        self.outer.clone()
    }

    fn prompt(&self, prompt: AuthPrompt) -> BoxFuture<'_, Result<JsString, CallbackError>> {
        Box::pin(async move {
            match prompt.kind {
                pi_ai::auth::AuthPromptKind::Select { .. } => Ok("browser".into()),
                pi_ai::auth::AuthPromptKind::ManualCode { .. } => {
                    let signal = prompt.signal.expect("manual input cancellation signal");
                    self.started.lock().unwrap().take().unwrap().send(signal).unwrap();
                    Err(CallbackError::from_rejection(self.outer.wait().await))
                }
                other => panic!("unexpected prompt: {other:?}"),
            }
        })
    }

    fn notify(&self, event: AuthEvent) -> Result<(), CallbackError> {
        assert!(matches!(event, AuthEvent::AuthUrl { .. }));
        Ok(())
    }
}

#[tokio::test]
async fn codex_outer_abort_during_manual_input_closes_callback_listener() {
    use std::net::TcpListener;
    use std::time::Duration;

    // Separate loopback address avoids racing the fixed-port listener leak test.
    const CALLBACK_ADDRESS: (&str, u16) = ("127.0.0.2", 1455);
    let available = TcpListener::bind(CALLBACK_ADDRESS).unwrap();
    drop(available);
    let outer = pi_js_compat::abort::AbortController::new();
    let (started, manual_signal) = tokio::sync::oneshot::channel();
    let callbacks = Arc::new(CancelManualInput {
        outer: outer.signal(),
        started: Mutex::new(Some(started)),
    });
    let oauth = pi_ai::auth::oauth::openai_codex::OpenAICodexOAuth::new().with_callback_host(CALLBACK_ADDRESS.0);
    let login = tokio::spawn(oauth.login(callbacks));
    let manual_signal = tokio::time::timeout(Duration::from_secs(5), manual_signal)
        .await
        .unwrap()
        .unwrap();
    assert!(!manual_signal.aborted());
    assert!(!outer.signal().aborted());
    assert_eq!(
        TcpListener::bind(CALLBACK_ADDRESS).unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );

    outer.abort(None);
    let error = tokio::time::timeout(Duration::from_secs(5), login)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    let reason = error.thrown_value();
    assert!(matches!(reason, AbortReason::DomException(_)));
    assert_eq!(
        reason.value(),
        js_json!({"name":"AbortError","message":"This operation was aborted","code":20})
    );
    assert_eq!(manual_signal.reason(), Some(reason));
    // Assert port release before dropping the Tokio runtime, not after process exit.
    assert!(TcpListener::bind(CALLBACK_ADDRESS).is_ok());
}

#[tokio::test]
async fn credential_store_keeps_original_modifier_rejection() {
    let store = pi_ai::auth::InMemoryCredentialStore::new();
    let raw = JsString::from_utf16(vec![0xd800]);
    for reason in [
        AbortReason::Value(JsValue::Null),
        AbortReason::Value(js_json!(false)),
        AbortReason::Value(js_json!(raw)),
        AbortReason::Value(js_json!({"message":"plain","nested":[false,3]})),
    ] {
        let thrown = reason.clone();
        let error = store
            .modify(
                "fixture",
                Arc::new(move |_| {
                    let error = AuthError::from(CallbackError::from_rejection(thrown.clone()));
                    Box::pin(async move { Err(error) })
                }),
            )
            .await
            .unwrap_err();
        assert_eq!(error.thrown_value(), reason);
        assert_eq!(store.read("fixture").await.unwrap(), None);
    }
}
