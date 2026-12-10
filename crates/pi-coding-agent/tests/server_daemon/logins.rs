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
    fixture.stop(&mut server).await;
}
