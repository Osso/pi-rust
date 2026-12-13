//! Behavioral tests for the managed `/opt/pi-project/models/mailbox.sock` client.

use super::*;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Binds a one-shot server on `dir`; the accept side is bounded at 5 s.
fn serve_once(dir: &Path, reply: &str) -> (PathBuf, std::thread::JoinHandle<String>) {
    let socket = dir.join("mailbox.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let reply = reply.to_owned();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut line = String::new();
                    BufReader::new(&mut stream).read_line(&mut line).unwrap();
                    assert!(line.ends_with('\n'), "request frame must end with newline: {line:?}");
                    stream.write_all(reply.as_bytes()).unwrap();
                    stream.flush().unwrap();
                    return line;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
    });
    (socket, server)
}

fn managed_message() -> ManagedMailboxMessage {
    ManagedMailboxMessage {
        sender_session_id: "sender-session".into(),
        recipient_session_id: "recipient-session".into(),
        body: "hello\r\nworld".into(),
        thread_id: Some("thread-1".into()),
    }
}

#[test]
fn managed_mailbox_client_sends_bounded_frame_and_returns_ok() {
    let dir = tempfile::tempdir().unwrap();
    let (socket, server) = serve_once(dir.path(), "{\"ok\":true}\n");

    let result = send_via_managed_mailbox(&socket, &managed_message());

    result.unwrap();
    let frame = server.join().unwrap();
    assert!(
        frame.len() <= 1_048_576,
        "request frame exceeds the 1 MiB cap: {} bytes",
        frame.len()
    );
    let value: serde_json::Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "body": "hello\r\nworld",
            "recipientSessionId": "recipient-session",
            "senderSessionId": "sender-session",
            "threadId": "thread-1",
        })
    );
}

#[test]
fn managed_mailbox_client_returns_server_error_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let (socket, server) = serve_once(dir.path(), "{\"ok\":false,\"error\":\"unknown recipient\"}\n");

    let result = send_via_managed_mailbox(&socket, &managed_message());

    assert_eq!(result.unwrap_err(), "unknown recipient");
    server.join().unwrap();
}

#[test]
fn managed_mailbox_client_rejects_oversized_body_without_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("mailbox.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut message = managed_message();
    message.body = JsString::from("x".repeat(1_048_576));

    let result = send_via_managed_mailbox(&socket, &message);
    assert!(result.unwrap_err().to_utf8_lossy().contains("exceeds 1 MiB"));
    assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}
