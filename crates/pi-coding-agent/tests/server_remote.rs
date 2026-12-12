#![cfg(unix)]

//! Real isolated server workers and the frozen peer, in both transport directions.

#[path = "server_remote/grant_admin.rs"]
mod grant_admin;
#[path = "server_remote/tool_session_grants.rs"]
mod tool_session_grants;

use std::time::Duration;

use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

const TIMEOUT: Duration = Duration::from_secs(40);

#[path = "server_remote/turn_activity.rs"]
mod turn_activity;

#[path = "server_remote/move_eligibility.rs"]
mod move_eligibility;

#[path = "server_remote/remote_set_model.rs"]
mod remote_set_model;

#[path = "server_remote/spoke_relink.rs"]
mod spoke_relink;

#[path = "server_remote/control_commands.rs"]
mod control_commands;

#[path = "server_remote/hub_restart.rs"]
mod hub_restart;

#[path = "support/model_server.rs"]
mod model_server;
use model_server::{Model, ModelRequest};

#[tokio::test]
async fn model_listener_serves_a_request_after_an_empty_connection() {
    let mut model = Model::new().await;
    drop(TcpStream::connect(model.endpoint).await.unwrap());
    let mut client = TcpStream::connect(model.endpoint).await.unwrap();
    client
        .write_all(b"POST / HTTP/1.1\r\nContent-Length: 13\r\n\r\n{\"turn\":\"ok\"}")
        .await
        .unwrap();
    assert_eq!(model.next().await.body, json!({"turn":"ok"}));
    model.finish().await.unwrap();
}

async fn assert_partial_model_request_fails(bytes: &[u8], expected: &str) {
    let model = Model::new().await;
    let mut client = TcpStream::connect(model.endpoint).await.unwrap();
    client.write_all(bytes).await.unwrap();
    client.shutdown().await.unwrap();
    let error = model.finish().await.expect_err("truncated request must fail teardown");
    assert!(error.is_panic() && error.to_string().contains(expected), "{error}");
}

#[tokio::test]
async fn model_listener_reports_partial_header_at_teardown() {
    assert_partial_model_request_fails(b"POST / HTTP/1.1\r\nContent-Len", "EOF in model request headers").await;
}

#[tokio::test]
async fn model_listener_reports_partial_body_at_teardown() {
    assert_partial_model_request_fails(
        b"POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\n{}",
        "read complete model request body",
    )
    .await;
}
