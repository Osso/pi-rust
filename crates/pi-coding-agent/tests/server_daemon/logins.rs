use super::*;
use serde_json::{Value, json};

fn seed_logins(fixture: &RealDaemonFixture) {
    std::fs::write(
        fixture.path("agent/models.json"),
        r#"{"providers":{"openai-codex-team":{"disabled":true}}}"#,
    )
    .unwrap();
    std::fs::write(
        fixture.path("agent/claude-bridge.json"),
        r#"{"provider":{"accountProfiles":["work","personal"]}}"#,
    )
    .unwrap();
    std::fs::write(fixture.path("agent/auth.json"), r#"{"openai-codex":{"type":"oauth","access":"secret-access","refresh":"secret-refresh","expires":1796962672552},"anthropic":{"type":"api_key","key":"secret-api"}}"#).unwrap();
}

#[tokio::test]
async fn logins_list_and_logout() {
    let fixture = RealDaemonFixture::new();
    seed_logins(&fixture);
    let (mut server, mut client) = fixture.start().await;
    let response = daemon_request(&mut client, json!({"id":"list","type":"list_logins"})).await;
    assert!(!response.to_string().contains("secret-"));
    let data = daemon_data(response);
    let entries = data["logins"].as_array().unwrap();
    let ids: Vec<_> = entries.iter().map(|entry| entry["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "claude-bridge:work",
            "claude-bridge:personal",
            "anthropic",
            "openai-codex",
            "openai-codex-gc"
        ]
    );
    assert_eq!(
        entries[0],
        json!({"id":"claude-bridge:work","name":"Claude subscription (claude-bridge work)","loggedIn":false,"expires":null})
    );
    assert_eq!(entries[2]["loggedIn"], false);
    assert_eq!(entries[2]["expires"], Value::Null);
    assert_eq!(
        entries[3],
        json!({"id":"openai-codex","name":"ChatGPT Plus/Pro (Codex Subscription)","loggedIn":true,"expires":1796962672552_i64})
    );
    let response = daemon_request(
        &mut client,
        json!({"id":"unknown","type":"start_login","provider":"openai-codex-team"}),
    )
    .await;
    assert_eq!(response["error"]["code"], "unknown_login");
    let response = daemon_request(
        &mut client,
        json!({"id":"logout","type":"logout","provider":"openai-codex"}),
    )
    .await;
    assert_eq!(daemon_data(response), json!({"id":"openai-codex","loggedIn":false}));
    let auth: Value = serde_json::from_slice(&std::fs::read(fixture.path("agent/auth.json")).unwrap()).unwrap();
    assert_eq!(auth, json!({"anthropic":{"type":"api_key","key":"secret-api"}}));
    std::fs::write(
        fixture.path("agent/settings.json"),
        r#"{"disabledExtensions":["claude-bridge"]}"#,
    )
    .unwrap();
    let data = daemon_data(daemon_request(&mut client, json!({"id":"disabled-extension","type":"list_logins"})).await);
    assert_eq!(data["logins"].as_array().unwrap().len(), 3);
    std::fs::write(fixture.path("agent/settings.json"), "{}").unwrap();
    std::fs::write(
        fixture.path("agent/models.json"),
        r#"{"providers":{"claude-bridge":{"disabled":true}}}"#,
    )
    .unwrap();
    let data = daemon_data(daemon_request(&mut client, json!({"id":"disabled-provider","type":"list_logins"})).await);
    assert_eq!(data["logins"].as_array().unwrap().len(), 4);
    assert_eq!(data["logins"][0]["id"], "anthropic");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn logins_start_cancel_and_replace() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = fixture.start().await;
    let first = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"start","type":"start_login","provider":"anthropic"}),
        )
        .await,
    );
    assert!(
        first["url"]
            .as_str()
            .unwrap()
            .starts_with("https://claude.ai/oauth/authorize?")
    );
    // A flow waiting for a browser must not block another server command.
    let hello = daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    assert_eq!(hello["version"], 1);
    let second = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"replace","type":"start_login","provider":"anthropic"}),
        )
        .await,
    );
    assert_ne!(first["loginId"], second["loginId"]);
    let response = daemon_request(
        &mut client,
        json!({"id":"stale","type":"finish_login","loginId":first["loginId"],"code":"unused"}),
    )
    .await;
    assert_eq!(response["error"]["code"], "unknown_login");
    let response = daemon_request(
        &mut client,
        json!({"id":"cancel","type":"cancel_login","loginId":second["loginId"]}),
    )
    .await;
    assert_eq!(response["success"], true, "{response}");
    let response = daemon_request(
        &mut client,
        json!({"id":"finish","type":"finish_login","loginId":second["loginId"],"code":"unused"}),
    )
    .await;
    assert_eq!(response["error"]["code"], "unknown_login");
    // A malformed state is rejected before the provider makes any token request.
    let third = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"start-again","type":"start_login","provider":"anthropic"}),
        )
        .await,
    );
    let response = daemon_request(&mut client, json!({"id":"bad-code","type":"finish_login","loginId":third["loginId"],"code":"http://localhost:53692/callback?code=test&state=wrong"})).await;
    assert_eq!(response["error"]["code"], "login_failed");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("state mismatch")
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn logins_forward_to_spoke() {
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let mut hub_server = hub.start("logins-hub", "logins-hub", None).await;
    let mut client = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    daemon_data(daemon_request(&mut client, json!({"id":"machines","type":"list_machines"})).await);
    let mut spoke_server = spoke
        .start("logins-spoke", "logins-hub", Some(&hub.path("runtime")))
        .await;
    daemon_event(&mut client, |frame| {
        frame["type"] == "machine_updated" && frame.to_string().contains("logins-spoke")
    })
    .await;
    let auth_path = spoke.path("agent/auth.json");
    std::fs::write(
        &auth_path,
        r#"{"openai-codex":{"type":"oauth","access":"spoke-token","refresh":"spoke-refresh","expires":1796962672552}}"#,
    )
    .unwrap();
    let data = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"list-remote","type":"list_logins","hostId":"logins-spoke"}),
        )
        .await,
    );
    assert_eq!(data["logins"][0]["id"], "claude-bridge:default");
    assert_eq!(data["logins"][2]["loggedIn"], true);
    assert!(!data.to_string().contains("spoke-token"));
    let data = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"logout-remote","type":"logout","hostId":"logins-spoke","provider":"openai-codex"}),
        )
        .await,
    );
    assert_eq!(data, json!({"id":"openai-codex","loggedIn":false}));
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&auth_path).unwrap()).unwrap(),
        json!({})
    );
    assert!(!hub.path("agent/auth.json").exists());
    stop_server(&mut spoke_server, &spoke.socket()).await;
    stop_server(&mut hub_server, &hub.socket()).await;
}
