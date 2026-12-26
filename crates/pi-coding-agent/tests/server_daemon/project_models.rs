use super::*;
use serde_json::json;

#[tokio::test]
async fn project_supervisor_refuses_unregistered_senders_without_a_model_catalog() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let mut socket = UnixStream::connect(fixture.path("runtime/pi/project-models/supervisor.sock"))
        .await
        .unwrap();
    let frame = json!({"kind":"goal_idle_review","payload":{},"senderSessionId":"unknown","senderAgentId":null,"timeoutMs":3000});
    socket.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
    let mut result = String::new();
    socket.read_to_string(&mut result).await.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        json!({"kind":"error","reason":"Unregistered project Supervisor sender"})
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn project_mailbox_rejects_an_unregistered_sender() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let mut socket = UnixStream::connect(fixture.path("runtime/pi/project-models/mailbox.sock"))
        .await
        .unwrap();
    let frame = json!({"action":"send","senderSessionId":"unknown","recipientSessionId":"pilot","body":"hello"});
    socket.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
    let mut result = String::new();
    tokio::time::timeout(Duration::from_secs(3), socket.read_to_string(&mut result))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        json!({"ok":false,"error":"Unregistered host sender"})
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn project_preferences_supply_host_agent_profiles_without_private_settings() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true,"federation":{"allow":[]}}));
    let path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    settings["agents"] = json!({"explore":{"model":"proxy/muse-ember-1.1","thinkingLevel":"high","apiKey":"private"}});
    settings["defaultProvider"] = json!("proxy");
    settings["secret"] = json!("private");
    std::fs::write(path, settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let file = fixture.path("runtime/pi/project-models/preferences.json");
    let prefs: serde_json::Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(
        prefs["agents"],
        json!({"explore":{"model":"proxy/muse-ember-1.1","thinkingLevel":"high"}})
    );
    assert_eq!(prefs["defaultProvider"], "proxy");
    assert!(prefs.get("server").is_none() && prefs.get("secret").is_none() && prefs.get("approvalPreset").is_none());
    fixture.stop(&mut server).await;
}

async fn post(fixture: &RealDaemonFixture, path: &str) -> String {
    let mut socket = UnixStream::connect(fixture.path("runtime/pi/project-models/proxy.sock"))
        .await
        .unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: pi-project.invalid\r\nContent-Type: application/json\r\nConnection: close\r\nAuthorization: Bearer ignored\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut result = String::new();
    socket.read_to_string(&mut result).await.unwrap();
    result
}

#[tokio::test]
async fn project_models_share_only_proxy_inference_and_follow_login_rotation() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", upstream.local_addr().unwrap());
    let config = json!({"providers":{"proxy":{"name":"test proxy","api":"openai-responses","baseUrl":url,"authHeader":true,"headers":{"x-private":"hidden"},"models":[{"id":"gpt-6.3-astra","name":"Astra"},{"id":"second","name":"Other","headers":{"x-private":"hidden"}}]},"unrelated":{"apiKey":"hidden"}}});
    std::fs::write(fixture.path("agent/models.json"), config.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let catalog = std::fs::read_to_string(fixture.path("runtime/pi/project-models/models.json")).unwrap();
    assert!(!catalog.contains("hidden") && !catalog.contains("unrelated") && !catalog.contains("127.0.0.1"));
    let config: serde_json::Value = serde_json::from_str(&catalog).unwrap();
    assert_eq!(config["providers"]["proxy"]["models"].as_array().unwrap().len(), 2);
    assert_eq!(config["providers"]["proxy"]["baseUrl"], "http://pi-project.invalid/v1");
    assert!(
        post(&fixture, "/v0/management/config")
            .await
            .starts_with("HTTP/1.1 403")
    );
    for (key, path) in [("fixture-a", "/v1/responses"), ("fixture-b", "/v1/images/generations")] {
        std::fs::write(
            fixture.path("agent/auth.json"),
            json!({"proxy":{"type":"api_key","key":key}}).to_string(),
        )
        .unwrap();
        let serve = async {
            let (stream, _) = upstream.accept().await.unwrap();
            let mut reader = tokio::io::BufReader::new(stream);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
            }
            assert!(headers.starts_with(&format!("POST {path} HTTP/1.1")));
            assert!(
                headers
                    .to_lowercase()
                    .contains(&format!("authorization: bearer {key}\r\n"))
            );
            assert!(!headers.contains("ignored"));
            let mut body = [0; 2];
            reader.read_exact(&mut body).await.unwrap();
            assert_eq!(&body, b"{}");
            reader
                .get_mut()
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 10\r\n\r\ndata: ok\n\n",
                )
                .await
                .unwrap();
        };
        let response = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(post(&fixture, path), serve).0
        })
        .await
        .unwrap();
        assert!(response.ends_with("data: ok\n\n") && !response.contains(key));
    }
    fixture.stop(&mut server).await;
}
