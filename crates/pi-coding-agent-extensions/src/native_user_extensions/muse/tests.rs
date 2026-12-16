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
