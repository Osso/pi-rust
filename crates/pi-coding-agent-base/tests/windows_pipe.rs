#![cfg(windows)]

use pi_coding_agent_base::local_ipc::{LocalListener, LocalStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn windows_pipe_rejects_duplicate_servers_and_carries_frames_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("server.sock");
    let listener = LocalListener::bind(&path).unwrap();
    assert!(LocalListener::bind(&path).is_err());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (client, accepted) = tokio::join!(LocalStream::connect(&path), listener.accept());
        let (mut input, mut output) = client.unwrap().into_split();
        let (mut reader, mut writer) = accepted.unwrap().0.into_split();
        output.write_all(b"hello\n").await.unwrap();
        let mut frame = [0; 6];
        reader.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"hello\n");
        writer.write_all(b"reply\n").await.unwrap();
        input.read_exact(&mut frame).await.unwrap();
        assert_eq!(&frame, b"reply\n");
    })
    .await
    .expect("local pipe handshake timed out");
}
