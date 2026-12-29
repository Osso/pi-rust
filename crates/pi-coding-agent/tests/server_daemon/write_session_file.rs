//! `write_session_file` for ordinary sessions. Managed sessions are in `file_manager_pilot`.

use super::*;
use serde_json::{Value, json};

pub(super) fn write_request(session: &str, name: &str, bytes: &[u8]) -> Value {
    let data = pi_js_compat::base64::buffer_to_base64(bytes);
    json!({"id":"write","type":"write_session_file","sessionId":session,"name":name,"data":data})
}

async fn store(client: &mut tokio::io::BufReader<UnixStream>, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let reply = daemon_request(client, write_request("saved", name, bytes)).await;
    daemon_data(reply)["path"].as_str().expect("stored path").into()
}

#[tokio::test]
async fn client_files_are_stored_beside_the_transcript_and_never_replaced() {
    let fixture = RealDaemonFixture::new();
    let transcript = fixture.seed_ended_session("saved");
    let before = std::fs::read(&transcript).unwrap();
    let (mut server, mut client) = fixture.start().await;

    let first = store(&mut client, "mail.eml", b"first\xff\x00").await;
    let second = store(&mut client, "mail.eml", b"second").await;
    let directory = std::path::Path::new(&transcript)
        .parent()
        .unwrap()
        .join("attachments")
        .join(std::path::Path::new(&transcript).file_stem().unwrap());
    assert_eq!(first.parent().unwrap(), directory);
    assert_eq!(std::fs::read(&first).unwrap(), b"first\xff\x00");
    assert_eq!(std::fs::read(&second).unwrap(), b"second");
    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&first), mode(&directory)), (0o600, 0o700));

    for (name, end) in [
        ("../../etc/pass\nwd", "-pass_wd".to_owned()),
        ("C:\\mail\\Übersicht.pdf", "-Übersicht.pdf".to_owned()),
        ("..", "-..".to_owned()),
        ("folder/", "-file".to_owned()),
        (&format!("{}.pdf", "é".repeat(200)), format!("-{}.pdf", "é".repeat(73))),
    ] {
        let stored = store(&mut client, name, b"x").await;
        assert_eq!(stored.parent().unwrap(), directory, "{name}");
        assert_eq!(stored.file_name().unwrap().to_str().unwrap()[8..], end, "{name}");
    }
    assert_eq!(std::fs::read(&transcript).unwrap(), before);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn refused_client_files_name_the_cause() {
    const LIMIT: usize = 40 * 1024 * 1024;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("saved");
    let (mut server, mut client) = fixture.start().await;
    let mut invalid = write_request("saved", "a.txt", b"");
    invalid["data"] = json!("no base64!");
    assert_session_command_errors(
        &mut client,
        [
            (
                write_request("unknown", "a.txt", b"x"),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                write_request("saved", "", b"x"),
                "invalid_request",
                "name must be a non-empty string".to_owned(),
            ),
            (invalid, "invalid_request", "data must be a base64 string".to_owned()),
            (
                write_request("saved", "large.bin", &vec![0; LIMIT + 1]),
                "too_large",
                "The file has 41943041 bytes; the limit is 41943040 bytes".to_owned(),
            ),
        ],
    )
    .await;
    let largest = store(&mut client, "limit.bin", &vec![0; LIMIT]).await;
    assert_eq!(std::fs::metadata(largest).unwrap().len(), LIMIT as u64);
    fixture.stop(&mut server).await;
}
