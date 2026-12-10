//! Credential, OAuth refresh, API key, env, and header resolution.

use super::*;

#[tokio::test]
async fn resolves_auth_stored_credential_owns_the_provider() {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let models = models_with_credentials(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "model-a")]).with_auth(ProviderAuth {
            api_key: Some(env_key_auth(Some("env-key"))),
            oauth: Some(test_oauth(Arc::new(|credential, _signal| {
                Box::pin(async move { Ok(credential) })
            }))),
        }),
    ));
    let model = test_model("p1", "model-a");

    assert_eq!(
        models.get_auth(&model).await.unwrap().unwrap().auth.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("env-key"))
    );
    assert_eq!(
        models
            .get_auth(&test_model("p1", "m1"))
            .await
            .unwrap()
            .unwrap()
            .auth
            .api_key
            .as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("env-key"))
    );
    assert_eq!(
        pi_ai::auth::resolve_provider_auth(
            "p1",
            models.get_provider("p1").unwrap().auth(),
            pi_ai::auth::AuthModel::Chat(model.clone()),
            credentials.clone(),
            pi_ai::auth::default_provider_auth_context(),
            pi_ai::auth::AuthResolutionOverrides {
                api_key: Some(("explicit-key".to_owned()).into()),
                ..Default::default()
            }
        )
        .await
        .unwrap()
        .unwrap()
        .auth
        .api_key
        .as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("explicit-key"))
    );

    credentials
        .modify(
            "p1",
            Arc::new(|_| Box::pin(async { Ok(Some(oauth_credential("oauth-token", now_ms() + 600_000.0))) })),
        )
        .await
        .unwrap();
    let resolution = models.get_auth(&test_model("p1", "m1")).await.unwrap().unwrap();
    assert_eq!(
        resolution.auth.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("oauth-token"))
    );
    assert_eq!(
        resolution.source.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("OAuth"))
    );

    credentials
        .modify(
            "p1",
            Arc::new(|_| {
                Box::pin(async {
                    Ok(Some(Credential::ApiKey(ApiKeyCredential {
                        key: Some(("stored-key".to_owned()).into()),
                        env: None,
                    })))
                })
            }),
        )
        .await
        .unwrap();
    let resolution = models.get_auth(&test_model("p1", "m1")).await.unwrap().unwrap();
    assert_eq!(
        resolution.auth.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("stored-key"))
    );
    assert_eq!(
        resolution.source.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("stored"))
    );
}

#[tokio::test]
async fn stored_credential_without_matching_handler_blocks_ambient_fallback() {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    let models = models_with_credentials(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")])
            .with_auth(ProviderAuth::api_key(env_key_auth(Some("env-key")))),
    ));
    credentials
        .modify(
            "p1",
            Arc::new(|_| Box::pin(async { Ok(Some(oauth_credential("a", 0.0))) })),
        )
        .await
        .unwrap();
    assert_eq!(models.get_auth(&test_model("p1", "m1")).await.unwrap(), None);
}

#[tokio::test]
async fn oauth_refresh_failure_returns_oauth_code_and_preserves_credential() {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    credentials
        .modify(
            "p1",
            Arc::new(|_| Box::pin(async { Ok(Some(oauth_credential("old", 0.0))) })),
        )
        .await
        .unwrap();
    let models = models_with_credentials(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")]).with_auth(ProviderAuth::oauth(test_oauth(Arc::new(
            |_credential, _signal| {
                Box::pin(async { Err(AuthError::failed("token refresh failed (400): invalid_grant")) })
            },
        )))),
    ));
    let error = models.get_auth(&test_model("p1", "m1")).await.unwrap_err();
    assert_eq!(error.code, ModelsErrorCode::Oauth);
    assert_eq!(error.message, "OAuth refresh failed for p1");
    assert_eq!(
        error.cause.as_deref().unwrap().as_error().unwrap().message,
        "token refresh failed (400): invalid_grant"
    );
    assert_eq!(
        credentials
            .read("p1")
            .await
            .unwrap()
            .unwrap()
            .as_oauth()
            .unwrap()
            .access
            .to_utf8()
            .unwrap(),
        "old"
    );
}

#[tokio::test]
async fn unexpired_oauth_tokens_never_lock_or_refresh_even_when_short_lived() {
    let credentials = Arc::new(CountingStore {
        inner: InMemoryCredentialStore::new(),
        modifies: AtomicUsize::new(0),
    });
    credentials
        .inner
        .modify(
            "p1",
            Arc::new(|_| Box::pin(async { Ok(Some(oauth_credential("valid", now_ms() + 600_000.0))) })),
        )
        .await
        .unwrap();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let oauth = test_oauth({
        let refreshes = Arc::clone(&refreshes);
        Arc::new(move |credential, _signal| {
            let refreshes = Arc::clone(&refreshes);
            Box::pin(async move {
                refreshes.fetch_add(1, Ordering::SeqCst);
                Ok(OAuthCredential::new(
                    credential.refresh,
                    "new-token",
                    now_ms() + 3_600_000.0,
                ))
            })
        })
    });
    let models = models_with_credentials(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")])
            .with_auth(ProviderAuth::oauth(Arc::clone(&oauth) as Arc<dyn OAuthAuth>)),
    ));
    assert_eq!(
        models
            .get_auth(&test_model("p1", "m1"))
            .await
            .unwrap()
            .unwrap()
            .auth
            .api_key
            .as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("valid"))
    );
    assert_eq!(credentials.modifies.load(Ordering::SeqCst), 0);

    credentials
        .inner
        .modify(
            "p1",
            Arc::new(|_| Box::pin(async { Ok(Some(oauth_credential("short", now_ms() + 60_000.0))) })),
        )
        .await
        .unwrap();
    assert_eq!(
        models
            .get_auth(&test_model("p1", "m1"))
            .await
            .unwrap()
            .unwrap()
            .auth
            .api_key
            .as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("short"))
    );
    assert_eq!(credentials.modifies.load(Ordering::SeqCst), 0);
    assert_eq!(refreshes.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn serializes_concurrent_oauth_refreshes() {
    let credentials = Arc::new(InMemoryCredentialStore::new());
    credentials
        .modify(
            "p1",
            Arc::new(|_| Box::pin(async { Ok(Some(oauth_credential("old", 0.0))) })),
        )
        .await
        .unwrap();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let models = models_with_credentials(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")]).with_auth(ProviderAuth::oauth(test_oauth({
            let refreshes = Arc::clone(&refreshes);
            Arc::new(move |_credential, _signal| {
                let refreshes = Arc::clone(&refreshes);
                Box::pin(async move {
                    let count = refreshes.fetch_add(1, Ordering::SeqCst) + 1;
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    Ok(OAuthCredential::new(
                        "r2",
                        format!("new-{count}"),
                        now_ms() + 3_600_000.0,
                    ))
                })
            })
        }))),
    ));

    let (left, right) = tokio::join!(
        models.get_auth(&test_model("p1", "m1")),
        models.get_auth(&test_model("p1", "m1"))
    );
    assert_eq!(
        left.unwrap().unwrap().auth.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("new-1"))
    );
    assert_eq!(
        right.unwrap().unwrap().auth.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("new-1"))
    );
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wraps_credential_store_and_api_key_failures() {
    struct FailingStore;
    impl CredentialStore for FailingStore {
        fn read(&self, _provider_id: &str) -> BoxFuture<'_, Result<Option<Credential>, AuthError>> {
            Box::pin(async { Err(AuthError::failed("disk on fire")) })
        }

        fn modify(
            &self,
            _provider_id: &str,
            _modifier: CredentialModifier,
        ) -> BoxFuture<'_, Result<Option<Credential>, AuthError>> {
            Box::pin(async { Ok(None) })
        }
        fn delete(&self, _provider_id: &str) -> BoxFuture<'_, Result<(), AuthError>> {
            Box::pin(async { Ok(()) })
        }
    }
    let models = models_with_credentials(Arc::new(FailingStore));
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")])
            .with_auth(ProviderAuth::api_key(env_key_auth(Some("env-key")))),
    ));
    let error = models.get_auth(&test_model("p1", "m1")).await.unwrap_err();
    assert_eq!(error.code, ModelsErrorCode::Auth);
    assert_eq!(error.message, "Credential store read failed for p1");
    assert_eq!(
        error.cause.as_deref().unwrap().as_error().unwrap().message,
        "disk on fire"
    );

    struct FailingKey;
    impl ApiKeyAuth for FailingKey {
        fn name(&self) -> JsString {
            "Failing".into()
        }
        fn resolve(&self, _input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
            Box::pin(async { Err(AuthError::failed("nope")) })
        }
    }
    let models = create_models(CreateModelsOptions::default());
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")]).with_auth(ProviderAuth::api_key(Arc::new(FailingKey))),
    ));
    let error = models.get_auth(&test_model("p1", "m1")).await.unwrap_err();
    assert_eq!(error.code, ModelsErrorCode::Auth);
    assert_eq!(error.message, "API key auth failed for provider p1");
    assert_eq!(error.cause.as_deref().unwrap().as_error().unwrap().message, "nope");
}

#[tokio::test]
async fn explicit_request_api_key_and_env_resolve_provider_auth() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    struct ScopedAuth;
    impl ApiKeyAuth for ScopedAuth {
        fn name(&self) -> JsString {
            "Scoped".into()
        }
        fn resolve(&self, input: ApiKeyResolveInput) -> BoxFuture<'static, Result<Option<AuthResult>, AuthError>> {
            let ctx = input.ctx;
            let credential = input.credential;
            Box::pin(async move {
                let account = credential
                    .as_ref()
                    .and_then(|credential| credential.env.as_ref())
                    .and_then(|env| env.get("ACCOUNT_ID").cloned())
                    .or(ctx.env("ACCOUNT_ID").await?);
                let Some(account) = account else {
                    return Ok(None);
                };
                let Some(key) = credential.and_then(|credential| credential.key) else {
                    return Ok(None);
                };
                Ok(Some(AuthResult {
                    auth: ModelAuth {
                        api_key: Some(key),
                        headers: None,
                        base_url: Some(pi_js_compat::js_format!("https://example.test/{}", account)),
                    },
                    env: Some(IndexMap::from([("ACCOUNT_ID".to_owned(), account)])),
                    source: None,
                }))
            })
        }
    }
    let models = models();
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")])
            .with_auth(ProviderAuth::api_key(Arc::new(ScopedAuth)))
            .with_calls(Arc::clone(&calls)),
    ));
    let model = test_model("p1", "model-a");
    models
        .complete_simple(
            model,
            context(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    request: ProviderRequestOptions {
                        api_key: Some(("explicit-key".to_owned()).into()),
                        env: Some(IndexMap::from([("ACCOUNT_ID".into(), "acct".into())])),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let calls = calls.lock().unwrap();
    assert_eq!(calls[0].model.base_url, "https://example.test/acct");
    assert_eq!(
        calls[0].options.request.api_key.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("explicit-key"))
    );
    assert_eq!(
        calls[0].options.request.env,
        Some(IndexMap::from([("ACCOUNT_ID".into(), "acct".into())]))
    );
}

#[tokio::test]
async fn merges_auth_options_and_keeps_model_headers_for_the_api_adapter() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let models = models();
    models.set_provider(provider(
        TestProvider::new("p1", vec![test_model("p1", "m1")])
            .with_auth(ProviderAuth::api_key(Arc::new(HeaderAuth)))
            .with_calls(Arc::clone(&calls)),
    ));
    let mut model = test_model("p1", "model-a");
    model.headers = Some(IndexMap::from([
        ("x-model".into(), "model".into()),
        ("x-shared".into(), "model".into()),
    ]));

    let result = models
        .complete_simple(
            model.clone(),
            context(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    request: ProviderRequestOptions {
                        api_key: Some(("explicit-key".to_owned()).into()),
                        headers: Some(IndexMap::from([
                            ("authorization".into(), Some("Explicit token".into())),
                            ("x-b".into(), Some("explicit".into())),
                        ])),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(result.stop_reason, StopReason::Stop);
    {
        let calls = calls.lock().unwrap();
        assert_eq!(
            calls[0].options.request.api_key.as_ref(),
            Some(&pi_js_compat::js_json::JsString::from("explicit-key"))
        );
        let headers = calls[0].options.request.headers.as_ref().unwrap();
        assert_eq!(
            headers.get("authorization").unwrap().as_ref(),
            Some(&pi_js_compat::js_json::JsString::from("Explicit token"))
        );
        assert_eq!(
            headers.get("x-a").unwrap().as_ref(),
            Some(&pi_js_compat::js_json::JsString::from("auth"))
        );
        assert_eq!(
            headers.get("x-b").unwrap().as_ref(),
            Some(&pi_js_compat::js_json::JsString::from("explicit"))
        );
        assert_eq!(calls[0].model.base_url, "https://auth.test/v1");
    }

    models
        .complete_simple(
            model,
            context(),
            SimpleStreamOptions {
                stream: StreamOptions {
                    request: ProviderRequestOptions {
                        headers: Some(IndexMap::from([
                            ("x-explicit".into(), Some("explicit".into())),
                            ("X-Shared".into(), Some("explicit".into())),
                        ])),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let calls = calls.lock().unwrap();
    let headers = calls[1].options.request.headers.as_ref().unwrap();
    // models.ts:249–253 merges auth/explicit options; model headers stay on model.
    assert!(!headers.contains_key("x-model"));
    assert_eq!(
        calls[1].model.headers.as_ref().unwrap().get("x-model"),
        Some(&"model".into())
    );
    assert_eq!(
        headers.get("x-explicit").unwrap().as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("explicit"))
    );
    assert_eq!(
        headers.get("X-Shared").unwrap().as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("explicit"))
    );
}
