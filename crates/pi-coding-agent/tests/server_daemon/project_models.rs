use super::*;
use serde_json::{Value, json};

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
async fn project_preferences_follow_host_profile_updates_without_a_model_catalog() {
    let fixture = RealDaemonFixture::new();
    std::fs::remove_file(fixture.path("agent/models.json")).unwrap();
    let path = fixture.path("agent/settings.json");
    let mut settings = json!({
        "server": {"fileManagerPilot": true},
        "defaultProvider": "proxy",
        "agents": {"explore": {"model": "proxy/ember", "thinkingLevel": "high", "apiKey": "private-start"}},
        "approvalPreset": "auto-approve",
        "secret": "private-host-setting",
    });
    std::fs::write(&path, settings.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let preferences = fixture.path("runtime/pi/project-models/preferences.json");
    let initial = json!({
        "defaultProvider": "proxy",
        "agents": {"explore": {"model": "proxy/ember", "thinkingLevel": "high"}},
    });
    assert_eq!(read_preferences(&preferences), initial);

    settings["agents"]["explore"] = json!({"model": "proxy/astra", "apiKey": "private-replacement"});
    let replacement = path.with_extension("tmp");
    std::fs::write(&replacement, settings.to_string()).unwrap();
    std::fs::rename(&replacement, &path).unwrap();
    let replaced = json!({"defaultProvider": "proxy", "agents": {"explore": {"model": "proxy/astra"}}});
    wait_for_preferences(&preferences, &initial, &replaced).await;

    settings["agents"]["explore"]["thinkingLevel"] = json!("low");
    std::fs::write(&path, settings.to_string()).unwrap();
    let updated = json!({
        "defaultProvider": "proxy",
        "agents": {"explore": {"model": "proxy/astra", "thinkingLevel": "low"}},
    });
    wait_for_preferences(&preferences, &replaced, &updated).await;

    std::fs::remove_file(path).unwrap();
    wait_for_preferences(&preferences, &updated, &json!({})).await;
    fixture.stop(&mut server).await;
}

fn read_preferences(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

async fn wait_for_preferences(path: &Path, previous: &Value, expected: &Value) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let actual = read_preferences(path);
        if &actual == expected {
            return;
        }
        assert_eq!(&actual, previous, "Unexpected projection while waiting for {expected}");
        assert!(
            tokio::time::Instant::now() < deadline,
            "Preferences stayed at {actual}; expected {expected}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const WORKER_KEY: &str = "fixture-worker-key";

async fn post(fixture: &RealDaemonFixture, path: &str) -> String {
    let mut socket = UnixStream::connect(fixture.path("runtime/pi/project-models/proxy.sock"))
        .await
        .unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: pi-project.invalid\r\nContent-Type: application/json\r\nUser-Agent: fixture-worker/1.0\r\nConnection: close\r\nX-Pi-Exclude-Provider: from-project\r\nAuthorization: Bearer {WORKER_KEY}\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut result = String::new();
    socket.read_to_string(&mut result).await.unwrap();
    result
}

#[tokio::test]
async fn project_models_log_refused_upstream_without_request_data() {
    const HOST_KEY: &str = "fixture-host-key";
    const PRIVATE_QUERY: &str = "fixture-private-query";
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    // Reserve the port without listening so no other process can take it.
    let unavailable = tokio::net::TcpSocket::new_v4().unwrap();
    unavailable.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let url = format!("http://{}/v1", unavailable.local_addr().unwrap());
    let config = json!({"providers":{"proxy":{
        "api":"openai-responses", "baseUrl":url, "models":[{"id":"test","name":"Test"}]
    }}});
    std::fs::write(fixture.path("agent/models.json"), config.to_string()).unwrap();
    let auth = json!({"proxy":{"type":"api_key","key":HOST_KEY}});
    std::fs::write(fixture.path("agent/auth.json"), auth.to_string()).unwrap();

    let (mut server, mut client) = fixture.start().await;
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);
    let path = format!("/v1/responses?{PRIVATE_QUERY}");
    let response = tokio::time::timeout(Duration::from_secs(5), post(&fixture, &path))
        .await
        .unwrap();
    fixture.stop(&mut server).await;

    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert_eq!(head.lines().next(), Some("HTTP/1.1 502 Bad Gateway"));
    assert_eq!(body, "Project inference unavailable");
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    let diagnostic = "pi project inference forward: class=io; io_kind=Some(ConnectionRefused)";
    assert!(log.lines().any(|line| line == diagnostic), "Missing forward diagnostic");
    for private in [HOST_KEY, WORKER_KEY, PRIVATE_QUERY] {
        assert!(!log.contains(private), "Daemon log contains private fixture data");
    }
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
            assert!(!headers.contains(WORKER_KEY));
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

/// Answers the next upstream request and returns its headers in lower case.
async fn upstream_headers(upstream: &tokio::net::TcpListener) -> String {
    let (stream, _) = upstream.accept().await.unwrap();
    let mut reader = tokio::io::BufReader::new(stream);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
    }
    reader.read_exact(&mut [0; 2]).await.unwrap();
    let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    reader.get_mut().write_all(reply).await.unwrap();
    headers.to_lowercase()
}

#[tokio::test]
async fn project_models_mark_requests_of_projects_with_an_excluded_provider() {
    let fixture = RealDaemonFixture::new();
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", upstream.local_addr().unwrap());
    let config = json!({"providers":{"proxy":{"api":"openai-responses","baseUrl":url,"models":[{"id":"test"}]}}});
    std::fs::write(fixture.path("agent/models.json"), config.to_string()).unwrap();
    let auth = json!({"proxy":{"type":"api_key","key":"fixture-host-key"}});
    std::fs::write(fixture.path("agent/auth.json"), auth.to_string()).unwrap();
    let settings = |excluded: Value| {
        let settings = json!({"server":{"fileManagerPilot":true},"projectExcludedProviders":excluded});
        std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
    };
    settings(json!({"alpha":"vercel-token-pass","mistyped":"vercel-token-pass"}));
    let mapping = fixture.path("projects");
    let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(fixture.path("agent")).unwrap());
    let own_project = |name: &str| format!("{name} {uid} /{name}\n");
    std::fs::write(&mapping, own_project("alpha")).unwrap();
    let mut command = fixture.server_command();
    let mut server = command.env("PI_PROJECTS_MAPPING", &mapping).spawn().unwrap();
    let socket = connect_to_starting_daemon(&mut server, &fixture.path("runtime/pi/server.sock")).await;
    let mut client = tokio::io::BufReader::new(socket);
    daemon_data(daemon_request(&mut client, json!({"id":"hello","type":"hello","version":1})).await);

    for (project, marked) in [("alpha", true), ("beta", false)] {
        std::fs::write(&mapping, own_project(project)).unwrap();
        let exchange = async { tokio::join!(post(&fixture, "/v1/responses"), upstream_headers(&upstream)) };
        let (_, headers) = tokio::time::timeout(Duration::from_secs(10), exchange).await.unwrap();
        assert_eq!(
            headers.contains("x-pi-exclude-provider: vercel-token-pass\r\n"),
            marked,
            "{headers}"
        );
        assert!(!headers.contains("from-project"), "{headers}");
        assert!(headers.contains("user-agent: fixture-worker/1.0\r\n"), "{headers}");
    }

    let twice = own_project("alpha") + &own_project("beta");
    for rows in ["", "other 1 /other\n", &twice] {
        std::fs::write(&mapping, rows).unwrap();
        let reply = post(&fixture, "/v1/responses").await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{rows}: {reply}");
    }
    std::fs::write(&mapping, own_project("beta")).unwrap();
    for malformed in [json!(["alpha"]), json!({"beta":""}), json!({"beta":7})] {
        settings(malformed.clone());
        let reply = post(&fixture, "/v1/responses").await;
        assert!(reply.starts_with("HTTP/1.1 403"), "{malformed}: {reply}");
    }
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    assert!(log.contains("names an unknown project: mistyped"), "{log}");
}
