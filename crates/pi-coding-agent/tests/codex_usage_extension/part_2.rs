use super::*;

#[tokio::test]
async fn busy_usage_read_notifies_and_queues_next_turn() {
    let token = token_with_claims(json!({"https://api.openai.com/auth":{"chatgpt_account_id":"acct"}}));
    let fetch = Arc::new(StubFetch::new(vec![(200, "", "{}")]));
    let runtime = create_extension_runtime();
    let extension = load(&runtime, fetch).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = auth(&token);
    let handler = extension.read().commands["usage"].handler.clone();
    let harness = Harness::new(vec![extension], runtime, options).await;
    harness.idle.store(false, std::sync::atomic::Ordering::SeqCst);
    handler("".into(), harness.command_context()).await.unwrap();
    assert_eq!(harness.ui.notifications().len(), 1);
    assert_eq!(
        harness.actions.message_options.lock().unwrap()[0]
            .as_ref()
            .unwrap()
            .deliver_as,
        Some(pi_coding_agent::core::extensions::types::MessageDelivery::NextTurn)
    );
}

#[tokio::test]
async fn usage_deepseek_reads_each_pool_provider_and_keeps_partial_errors() {
    let routes = vec![
        json_route(
            "https://opencode.ai/zen/go/v1/usage",
            json!({"usage": {
                "rolling": {"percent": 32.0, "resetsAt": "2026-11-05T08:07:54.000Z"},
                "weekly": {"percent": 21.0, "resetsAt": "2026-11-09T00:00:00.000Z"},
                "monthly": {"percent": 10.0, "resetsAt": "2026-12-04T21:17:30.000Z"}
            }}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/whoami",
            json!({"org": {"id": "Az09 *_-.~!+'()/%&=é😀"}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/billing/credits?orgId=Az09%20*_-.~!%2B'()%2F%25%26%3D%C3%A9%F0%9F%98%80",
            json!({"credits":{"monthlyCredits":69.99},"windowLimits":{
                "fiveHour":{"used":7.0,"cap":14.0,"resetAt":0.0},
                "weekly":{"used":17.5,"cap":35.0,"resetAt":1_800_604_800_000.0}
            }}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/billing/subscriptions?orgId=Az09%20*_-.~!%2B'()%2F%25%26%3D%C3%A9%F0%9F%98%80",
            json!({"data":{"currentPeriodStart":"since +~:*'ñ🚀","currentPeriodEnd":"2026-12-04T21:58:11.000Z"}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/usage/summary?orgId=Az09+*_-.%7E%21%2B%27%28%29%2F%25%26%3D%C3%A9%F0%9F%98%80&since=since+%2B%7E%3A*%27%C3%B1%F0%9F%9A%80",
            json!({"totalMonthlyCredits":30.01}),
        ),
        (
            "https://api.pgsgrove.com/v1/usage".to_owned(),
            500,
            "Server Error".to_owned(),
            "boom".to_owned(),
        ),
        json_route(
            "https://api.deepseek.com/user/balance",
            json!({"balance_infos":[{"currency":"USD","total_balance":"50.00"}]}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/key",
            json!({"data":{"limit":1000.0,"limit_remaining":999.99,"limit_reset":"weekly","effective_budget":{"resets_at":"2026-11-09T00:00:00.000Z"}}}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/key",
            json!({"data":{"limit":1000.0,"limit_remaining":999.99,"limit_reset":"weekly","effective_budget":{"resets_at":"2026-11-09T00:00:00.000Z"}}}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/credits",
            json!({"data":{"total_credits":2100.0,"total_usage":1923.314149318}}),
        ),
        json_route(
            "https://openrouter.ai/api/v1/credits",
            json!({"data":{"total_credits":2100.0,"total_usage":1923.314149318}}),
        ),
    ];
    let fetch = Arc::new(RoutedFetch::new(routes));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[
        ("opencode-go", "go-key"),
        ("commandcode", "command-key"),
        ("open-grove", "grove-key"),
        ("deepseek", "deepseek-key"),
        ("openrouter", "router-key"),
        ("openrouter-gc", "router-gc-key"),
    ]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("deepseek".into(), harness.command_context())
        .await
        .expect("DeepSeek report");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "usage-deepseek");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().expect("provider report is UTF-8");
    assert!(report.contains("DeepSeek pool usage; - = not reported"));
    assert!(report.contains("32%"));
    assert!(report.contains("21%"));
    assert!(report.contains("10%"));
    assert!(report.contains("$69.99"));
    assert!(report.contains("commandcode"));
    assert!(report.contains("30.0%"));
    assert!(report.contains("$50.00"));
    assert!(report.contains("deepseek"));
    assert!(report.contains("$176.69"));
    assert!(report.contains("error: Open Grove usage request failed (500): boom"));
    assert_eq!(fetch.requests().len(), 11);
}

/// Frozen `orgId ? ... : ""`: an empty organization ID sends no `orgId` selector.
#[tokio::test]
async fn usage_deepseek_omits_an_empty_command_code_org_id() {
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.commandcode.ai/alpha/whoami", json!({"org": {"id": ""}})),
        json_route(
            "https://api.commandcode.ai/alpha/billing/credits",
            json!({"credits":{"monthlyCredits":5.0}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/billing/subscriptions",
            json!({"data":{"currentPeriodStart":"2026-11-04T21:58:11.000Z"}}),
        ),
        json_route(
            "https://api.commandcode.ai/alpha/usage/summary?since=2026-11-04T21%3A58%3A11.000Z",
            json!({"totalMonthlyCredits":1.0}),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("commandcode", "command-key")]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("deepseek".into(), harness.command_context())
        .await
        .expect("DeepSeek report");

    let urls = fetch
        .requests()
        .into_iter()
        .map(|request| request.url)
        .filter(|url| url.starts_with("https://api.commandcode.ai/"))
        .collect::<Vec<_>>();
    assert_eq!(
        urls,
        [
            "https://api.commandcode.ai/alpha/whoami",
            "https://api.commandcode.ai/alpha/billing/credits",
            "https://api.commandcode.ai/alpha/billing/subscriptions",
            "https://api.commandcode.ai/alpha/usage/summary?since=2026-11-04T21%3A58%3A11.000Z",
        ]
    );
}

#[tokio::test]
async fn usage_openai_scope_reads_account_and_admin_keys_for_platform_spend() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    // Editors may save the key with a UTF-8 BOM; JS trim() removes U+FEFF.
    std::fs::write(agent_dir.join("openai-admin.key"), "\u{feff}sk-admin-test\n").expect("write admin key");
    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64();
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        (
            "https://api.openai.com/v1/organization/costs?*".to_owned(),
            200,
            "OK".to_owned(),
            json!({"data":[
                {"start_time":0.0,"results":[{"amount":{"value":2.0,"currency":"usd"}}]},
                {"start_time":now_seconds,"results":[{"amount":{"value":0.5,"currency":"usd"}}]}
            ]})
            .to_string(),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("openai".into(), harness.command_context())
        .await
        .expect("OpenAI report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().expect("platform report is UTF-8");
    assert_eq!(messages[0].custom_type, "usage-openai");
    assert!(report.contains("OpenAI API platform spend; prepaid credit balance is not exposed"));
    assert!(report.contains("api-owner@example.com"));
    assert!(report.contains("$0.50"));
    assert!(report.contains("$2.50"));
    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url, "https://api.openai.com/v1/me");
    assert!(requests[1].url.contains("start_time="));
    assert!(requests[1].url.contains("bucket_width=1d&limit=31"));
    assert_eq!(requests[0].headers[0].1, "Bearer sk-openai");
    assert_eq!(requests[1].headers[0].1, "Bearer sk-admin-test");
}

#[tokio::test]
async fn usage_all_orders_fenced_account_platform_and_deepseek_sections() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    std::fs::write(agent_dir.join("openai-admin.key"), "sk-admin-test\n").expect("write admin key");
    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64();
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        (
            "https://api.openai.com/v1/organization/costs?*".to_owned(),
            200,
            "OK".to_owned(),
            json!({"data":[{"start_time":now_seconds,"results":[]}]}).to_string(),
        ),
        json_route(
            "https://api.deepseek.com/user/balance",
            json!({"balance_infos":[{"currency":"USD","total_balance":"50.00"}]}),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai"), ("deepseek", "deepseek-key")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    harness.idle.store(false, std::sync::atomic::Ordering::SeqCst);
    let handler = extension.read().commands["usage"].handler.clone();

    handler("all".into(), harness.command_context())
        .await
        .expect("all usage report");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "usage-all");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().expect("all report is UTF-8");
    let account = report.find("Account usage (all accounts)").expect("account title");
    let platform = report.find("OpenAI API platform spend").expect("platform title");
    let deepseek = report.find("DeepSeek pool usage").expect("DeepSeek title");
    assert!(account < platform && platform < deepseek);
    assert_eq!(report.matches("```").count(), 6);
    let notifications = harness.ui.notifications();
    assert_eq!(notifications.len(), 1);
    let notification = notifications[0].0.to_utf8().expect("notification is UTF-8");
    assert!(notification.contains("OpenAI API platform spend"));
    assert!(notification.contains("DeepSeek pool usage"));
    assert_eq!(
        harness.actions.message_options.lock().unwrap()[0]
            .as_ref()
            .and_then(|options| options.deliver_as),
        Some(pi_coding_agent::core::extensions::types::MessageDelivery::NextTurn)
    );
}

#[tokio::test]
async fn usage_claude_scope_sends_the_scoped_account_report_without_provider_reads() {
    let fetch = Arc::new(RoutedFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let harness = Harness::new(vec![extension.clone()], runtime, HarnessOptions::new("/repo")).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("claude".into(), harness.command_context())
        .await
        .expect("Claude report");

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages[0].custom_type, "usage-claude");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("Claude account usage; - = not reported"));
    assert!(text.contains("bridge not loaded"));
    assert!(fetch.requests().is_empty());
}

#[tokio::test]
async fn usage_deepseek_marks_missing_credentials_without_fetching() {
    let fetch = Arc::new(RoutedFetch::new(Vec::new()));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(&runtime, fetch_trait, None).await;
    let harness = Harness::new(vec![extension.clone()], runtime, HarnessOptions::new("/repo")).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("deepseek".into(), harness.command_context())
        .await
        .expect("DeepSeek report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("deepseek"));
    assert!(text.contains("not logged in"));
    assert!(fetch.requests().is_empty());
}

#[tokio::test]
async fn usage_openai_missing_admin_key_keeps_account_email_and_skips_costs() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    let fetch = Arc::new(RoutedFetch::new(vec![json_route(
        "https://api.openai.com/v1/me",
        json!({"email":"api-owner@example.com"}),
    )]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("openai".into(), harness.command_context())
        .await
        .expect("OpenAI report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("api-owner@example.com"));
    assert!(text.contains(format!(
        "no admin key: {}",
        agent_dir.join("openai-admin.key").display()
    )));
    let requests = fetch.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].url, "https://api.openai.com/v1/me");
}

#[tokio::test]
async fn usage_openai_cost_failure_keeps_the_account_email() {
    let directory = tempfile::tempdir().expect("temporary agent directory");
    let agent_dir = directory.path();
    let models_path = write_openai_models(agent_dir);
    std::fs::write(agent_dir.join("openai-admin.key"), "sk-admin-test").expect("write admin key");
    let fetch = Arc::new(RoutedFetch::new(vec![
        json_route("https://api.openai.com/v1/me", json!({"email":"api-owner@example.com"})),
        (
            "https://api.openai.com/v1/organization/costs?*".to_owned(),
            401,
            "Unauthorized".to_owned(),
            "denied".to_owned(),
        ),
    ]));
    let runtime = create_extension_runtime();
    let fetch_trait: Arc<dyn Fetch> = fetch.clone();
    let extension = load_with_fetch(
        &runtime,
        fetch_trait,
        Some(JsString::from(agent_dir.to_str().expect("UTF-8 agent dir"))),
    )
    .await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openai", "sk-openai")]);
    options.models_path = Some(models_path.into());
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    handler("openai".into(), harness.command_context())
        .await
        .expect("OpenAI report with an error row");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    assert!(text.contains("api-owner@example.com"));
    assert!(text.contains("error: OpenAI API costs usage request failed (401): denied"));
}

#[tokio::test]
async fn usage_deepseek_reports_a_failed_openrouter_key_request_without_waiting_for_credits() {
    let fetch: Arc<dyn Fetch> = Arc::new(PendingCreditsFetch(RoutedFetch::new(vec![(
        "https://openrouter.ai/api/v1/key".to_owned(),
        503,
        "Service Unavailable".to_owned(),
        "busy".to_owned(),
    )])));
    let runtime = create_extension_runtime();
    let extension = load_with_fetch(&runtime, fetch, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("openrouter", "router-key")]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        handler("deepseek".into(), harness.command_context()),
    )
    .await
    .expect("a failed key request settles the row like Promise.all")
    .expect("DeepSeek report");

    let messages = harness.actions.messages.lock().unwrap();
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().unwrap();
    assert!(
        report.contains("error: OpenRouter usage request failed (503): busy"),
        "{report}"
    );
}

#[tokio::test]
async fn bundled_usage_uses_the_runtime_http_idle_timeout() {
    let proxy = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let root = tempfile::tempdir().unwrap();
    let mut output = Box::pin(spawn_usage_with_proxy(root.path(), &proxy_url).wait_with_output());
    let connect = receive_loopback_request(proxy, "CONNECT chatgpt.com:443 HTTP/1.1");
    let socket = tokio::select! {
        early = &mut output => panic!("pi exited before the usage request reached the proxy: {early:?}"),
        connected = timeout(Duration::from_secs(10), connect) => connected.expect("pi must reach the usage proxy"),
    };

    // Keep the proxy connected without sending response headers.
    let output = timeout(STALLED_RESPONSE_BOUND, output)
        .await
        .expect("/usage must stop waiting for headers after the configured 500 ms idle timeout")
        .unwrap();
    drop(socket);
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .lines()
            .any(|line| line == "Extension error (command:usage): fetch failed"),
        "{stderr}"
    );
}

#[tokio::test]
async fn usage_deepseek_reports_command_code_status_without_waiting_for_the_error_body() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let fetch = Arc::new(CommandCodeLoopbackFetch {
        endpoint: format!("http://{}/alpha/whoami", listener.local_addr().unwrap()),
        fetch: pi_ai::http::fetch_with_options(Default::default()).unwrap(),
    });
    let runtime = create_extension_runtime();
    let extension = load_with_fetch(&runtime, fetch, None).await;
    let mut options = HarnessOptions::new("/repo");
    options.auth = api_key_auth(&[("commandcode", "command-key")]);
    let harness = Harness::new(vec![extension.clone()], runtime, options).await;
    let handler = extension.read().commands["usage"].handler.clone();

    let serve = async {
        let mut socket = receive_loopback_request(listener, "GET /alpha/whoami HTTP/1.1").await;
        socket
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 32\r\n\r\npartial")
            .await
            .unwrap();
        socket
    };
    let mut report = handler("deepseek".into(), harness.command_context());
    let socket = tokio::select! {
        early = &mut report => panic!("usage returned before the fixture sent the 503 response: {early:?}"),
        sent = timeout(STALLED_RESPONSE_BOUND, serve) => sent.expect("Command Code usage must reach the server"),
    };
    timeout(STALLED_RESPONSE_BOUND, report)
        .await
        .expect("the Command Code row must settle with the HTTP status while the error body is stalled")
        .expect("DeepSeek report");
    drop(socket);

    let messages = harness.actions.messages.lock().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].custom_type, "usage-deepseek");
    let CustomMessageContent::Text(text) = &messages[0].content else {
        panic!("text report expected");
    };
    let report = text.to_utf8().unwrap();
    assert!(
        report.lines().any(
            |line| line.contains("commandcode") && line.ends_with("error: Command Code usage request failed (503)")
        ),
        "{report}"
    );
}
