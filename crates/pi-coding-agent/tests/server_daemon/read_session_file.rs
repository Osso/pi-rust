//! `read_session_file` for ordinary sessions. Managed sessions are in `file_manager_pilot`.

use super::*;
use serde_json::{Value, json};

pub(super) const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";
pub(super) const PNG_BASE64: &str = "iVBORw0KGgpmaXh0dXJl";
const LIMIT: u64 = 20 * 1024 * 1024;

pub(super) fn read_request(session: &str, path: impl serde::Serialize) -> Value {
    json!({"id":"read","type":"read_session_file","sessionId":session,"path":path})
}

#[tokio::test]
async fn ended_session_file_is_read_without_a_worker_or_transcript_change() {
    let fixture = RealDaemonFixture::new();
    let transcript = fixture.seed_ended_session("saved");
    let before = std::fs::read(&transcript).unwrap();
    std::fs::write(fixture.path("work/shot.png"), PNG).unwrap();
    std::fs::write(fixture.path("home/report.pdf"), b"%PDF-1.7\n\xff\x00").unwrap();
    std::fs::write(fixture.path("work/notes.txt"), "notes").unwrap();
    let (mut server, mut client) = fixture.start().await;

    let png = json!({"mimeType":"image/png","data":PNG_BASE64});
    for (path, expected) in [
        (json!("shot.png"), png.clone()),
        (json!(fixture.path("work/shot.png")), png),
        (
            json!("~/report.pdf"),
            json!({"mimeType":"application/pdf","data":"JVBERi0xLjcK/wA="}),
        ),
        (
            json!("notes.txt"),
            json!({"mimeType":"application/octet-stream","data":"bm90ZXM="}),
        ),
    ] {
        let reply = daemon_request(&mut client, read_request("saved", &path)).await;
        assert_eq!(daemon_data(reply), expected, "{path}");
    }

    let list = json!({"id":"list","type":"list_sessions","includeEnded":true});
    let listed = daemon_data(daemon_request(&mut client, list).await);
    assert_eq!(listed["sessions"][0]["status"], "ended", "{listed}");
    assert_eq!(std::fs::read(&transcript).unwrap(), before);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn unreadable_session_files_name_the_cause() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("saved");
    let sparse = |name: &str, size| {
        let file = std::fs::File::create(fixture.path(name)).unwrap();
        file.set_len(size).unwrap();
    };
    sparse("work/limit.bin", LIMIT);
    sparse("work/large.bin", LIMIT + 1);
    rustix::fs::mkfifoat(rustix::fs::CWD, fixture.path("work/pipe"), rustix::fs::Mode::RUSR).unwrap();
    let (mut server, mut client) = fixture.start().await;

    let failure = |name: &str, cause: &str| format!("Could not read {}: {cause}", fixture.path(name).display());
    assert_session_command_errors(
        &mut client,
        [
            (
                read_request("saved", "missing.png"),
                "read_failed",
                failure("work/missing.png", "No such file or directory (os error 2)"),
            ),
            (
                read_request("saved", "pipe"),
                "read_failed",
                failure("work/pipe", "Not a regular file"),
            ),
            (
                read_request("saved", "large.bin"),
                "read_failed",
                failure(
                    "work/large.bin",
                    "The file has 20971521 bytes; the limit is 20971520 bytes",
                ),
            ),
            (
                read_request("unknown", "shot.png"),
                "not_found",
                "Session is not in the session directory".to_owned(),
            ),
            (
                read_request("saved", ""),
                "invalid_request",
                "path must be a non-empty string".to_owned(),
            ),
        ],
    )
    .await;
    let largest = daemon_data(daemon_request(&mut client, read_request("saved", "limit.bin")).await);
    assert_eq!(largest["data"].as_str().unwrap().len() as u64, LIMIT.div_ceil(3) * 4);
    fixture.stop(&mut server).await;
}
