use super::super::device_push::{RecordedRequest, read_mock_request};
use super::*;
use tokio::sync::mpsc;

const KEY: &str = "exa-test-key";

/// Exa stand-in on a local port: answers every search with one source.
async fn start_exa() -> (std::net::SocketAddr, mpsc::UnboundedReceiver<RecordedRequest>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, requests) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let sender = sender.clone();
            tokio::spawn(async move {
                let mut socket = tokio::io::BufReader::new(socket);
                while let Some(request) = read_mock_request(&mut socket).await {
                    let _ = sender.send(request);
                    let body =
                        r#"{"results":[{"title":"Lamp","url":"https://example.org/lamp","highlights":["Brass."]}]}"#;
                    let reply = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                    socket.get_mut().write_all(reply.as_bytes()).await.unwrap();
                }
            });
        }
    });
    (address, requests)
}

/// The daemon alone reads the key: a managed worker gets the sources, and a host worker's
/// `web_search` tool takes the same way.
#[tokio::test]
async fn managed_and_host_workers_search_with_the_key_of_the_daemon() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let secrets = fixture.path("home/.local/state/maintenance/secrets");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::write(secrets.join("exa.key"), KEY).unwrap();
    let (address, mut requests) = start_exa().await;
    let mut command = fixture.server_command();
    command.env("PI_EXA_ENDPOINT", format!("http://{address}"));
    let (mut server, mut client) = launch(&fixture, &mut command).await;
    let host = start_daemon_session(&fixture, &mut client).await;
    let start = json!({"id":"managed","type":"start_session","cwd":ROOT});
    let project = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    for session in [&project, &host] {
        let attach = json!({"id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
        daemon_data(daemon_request(&mut client, attach).await);
    }

    let probe = json!({"type":"get_messages","probe":{"method":"web_search","payload":{"query":"brass lamp"}}});
    let tool = json!({"type":"call_tool","toolName":"web_search","params":{"query":"brass lamp"}});
    for (session, command) in [(&project, probe.clone()), (&host, tool)] {
        let reply = daemon_rpc(&mut client, session, command).await.to_string();
        assert!(
            reply.contains("https://example.org/lamp") && reply.contains("> Brass."),
            "{reply}"
        );
        assert!(!reply.contains(KEY), "{reply}");
        let request = requests.recv().await.unwrap();
        assert_eq!(request.path, "/search");
        assert_eq!(request.header("authorization"), Some(format!("Bearer {KEY}").as_str()));
        assert_eq!(request.json()["query"], "brass lamp");
    }

    std::fs::remove_file(secrets.join("exa.key")).unwrap();
    let refused = daemon_rpc(&mut client, &project, probe).await["response"]["data"].clone();
    assert_eq!(refused["success"], false, "{refused}");
    assert!(
        refused["error"].as_str().unwrap().contains("API key is missing"),
        "{refused}"
    );
    fixture.stop(&mut server).await;
    let log = std::fs::read_to_string(fixture.path("daemon.log")).unwrap();
    assert!(!log.contains(KEY), "{log}");
}
