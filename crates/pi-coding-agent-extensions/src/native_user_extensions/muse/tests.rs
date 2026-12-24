use super::*;
use pi_ai::types::Tool;
use serde_json::json;

#[test]
fn muse_plan_percentages_for_footer() {
    let report =
        "Tier: Muse Code Everyday Usage\nWindow: 5% used, resets in 4h 48m\nWeekly: 1% used, resets in 4d 14h\n";
    assert_eq!(registration::usage(report).as_deref(), Some("Muse 5h 5% weekly 1%"));
}

#[tokio::test]
async fn muse_mcp_holds_request_until_pi_replies() {
    let tool = Tool::new("echo", "Echo", json!({"type":"object"}));
    let mut server = mcp::Server::bind(vec![tool]).await.unwrap();
    let addr = server.addr;
    let token = server.token.clone();
    let request = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
        let body=json!({"jsonrpc":"2.0","id":37,"method":"tools/call","params":{"_meta":{"callId":"pi-7"},"name":"echo","arguments":{"text":"hi"}}}).to_string();
        let post = format!(
            "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(post.as_bytes()).await.unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).await.unwrap();
        serde_json::from_str::<serde_json::Value>(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    });
    let call = server.recv().await.unwrap();
    assert_eq!(call.tool.name, "echo");
    assert_eq!(call.tool.id, "pi-7");
    assert!(!request.is_finished());
    let result = json!({"content":[{"type":"text","text":"pi-result"}],"isError":false});
    call.reply.send(result.clone()).unwrap();
    assert_eq!(request.await.unwrap(), json!({"jsonrpc":"2.0","id":37,"result":result}));
}

/// 2026-12-24: each session start on aso waited about 420 ms for Muse to list its models.
#[tokio::test]
async fn muse_catalog_is_read_from_muse_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("muse");
    let started = dir.path().join("started");
    let catalog = json!({"id":2,"result":{"source":"providerCatalog","models":[{
        "modelId":"muse-spark","displayLabel":"Muse Spark","variants":["low"],"contextLimit":1000,"outputLimit":100
    }]}});
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = skills ]; then echo '{{"skills":[]}}'; exit; fi
echo serve >> '{}'
read initialize; echo '{{"id":1,"result":{{}}}}'
read initialized; read list; echo '{catalog}'
"#,
        started.display()
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let config = Config {
        bin,
        home: dir.path().to_path_buf(),
        ..Config::default()
    };
    let starts = || std::fs::read_to_string(&started).unwrap().lines().count();

    for _ in 0..2 {
        let models = registration::catalog(&config, dir.path()).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "muse-spark");
        assert_eq!(starts(), 1);
    }

    let two_days_ago = std::time::SystemTime::now() - Duration::from_secs(48 * 60 * 60);
    let cache = std::fs::File::options()
        .write(true)
        .open(dir.path().join("muse-catalog.json"))
        .unwrap();
    cache.set_modified(two_days_ago).unwrap();
    registration::catalog(&config, dir.path()).await.unwrap();
    assert_eq!(starts(), 2);
}
